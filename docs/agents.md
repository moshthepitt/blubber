# Handler task index

Start with your handler's task below, then run both [Check the handler](#check-the-handler) and [Test the handler](#test-the-handler) before you finish.

## Find the task

| Task | Read | Trap |
| --- | --- | --- |
| Create or allocate an account | [guide](guide.md#create-an-account), [recipes](recipes.md#create-with-pda-payers-and-spare-capacity) | PDA seeds must end with the bump byte. |
| Authorise and grow an account | [guide](guide.md#grow-the-queue), [recipes](recipes.md#grow-an-indexed-string-list) | Check signers and stored authority before calling `pinocchio::edit` with `Grow::Spare`. |
| Shrink and refund rent | [recipes](recipes.md#trim-and-refund-rent) | Shrinking collections frees logical bytes only; call `pinocchio::trim` to resize and refund. |
| Close an account | [recipes](recipes.md#close-an-account-safely) | Always close via `pinocchio::close::<A>` so discriminator, borrow exclusion, recipient rent exemption and lamport drain stay atomic. |
| Pay rent from a program-owned treasury | [recipes](recipes.md#pay-from-a-program-owned-treasury) | Authenticate and debit the treasury first, then pass `Payer::Prepaid`. |
| Use Blubber with Anchor (`&mut [u8]`) | [recipes](recipes.md#use-blubber-in-an-anchor-handler) | Borrow `account_info.try_borrow_mut_data()?` and call `T::init`, `T::read` or `T::edit` directly. |
| Choose checked vs unchecked load | [trust model](trust-model.md#choose-a-load) | `read` and `edit` are always checked; `read_unchecked` and `edit_unchecked` check the header only; use `T::load_fixed_prefix` for truncated RPC prefix slices. |
| Update multiple fixed slots or map entries at once | [recipes](recipes.md#edit-disjoint-slots-and-batch-updates) | Drop `fixed_mut()` before resizing edits; duplicate keys or indices return `ErrorKind::DuplicateIndex`. |
| Borrow multiple fixed fields alongside variable edits | [SPEC.md](../SPEC.md#fixed-prefix-edits-and-disjoint-borrows) | Use `split_fixed_mut()` / `split_mut()` on `<Account>Edit` (with consuming `into_<field>()` / `into_<field>_mut()` on the returned `<Account>VarEdit`) or `split_fixed_mut()?` and `into_<field>()` / `into_<field>_mut()` on `<Record>Edit`. |
| Batch-append fixed slices, replace collections or upsert map entries | [recipes](recipes.md#edit-disjoint-slots-and-batch-updates) | Use `extend(&[T])` for single-pass fixed appends, `replace(...)` for full collection rewrites and `upsert` for safe read-modify-write map updates. |
| Call another program (CPI) | [recipes](recipes.md#call-another-program) | Finish the closure (or drop `&mut [u8]`) before CPI, then reopen with checked `read`/`edit` if the callee could mutate the account. |
| Migrate or evolve a schema | [trust model](trust-model.md#migrate-an-account), [recipes](recipes.md#migrate-a-borsh-account) | Use `pinocchio::migrate_prefix` / `pinocchio::migrate` (or `session::{migrate_from_prefix, write_migrated_slice}`); field, enum-variant or `semantic_epoch` changes alter the automatic discriminator. |
| Fix Pinocchio or Address type errors | [guide](guide.md#fix-a-version-mismatch) | Always import `AccountView` and `Address` from `blubber::pinocchio_sdk`. |
| Budget CU, heap or SBF stack | [performance](performance.md#budget-growth-and-memory) | Move large match arms or structs into `#[inline(never)]` helpers to stay under 3,840 B, and treat stack-frame warnings in `cargo build-sbf` logs as failures. |
| Export schema JSON and generate TS | [blubber-codegen](../tools/blubber-codegen/README.md), [blubber-client](../clients/typescript/README.md) | Enable `alloc` on the host, export `&[MyAccount::META]` via `blubber::meta::export_schema_json` and verify `blubber-codegen --check` in CI. |
| Browse the full repo docs map | [llms.txt](../llms.txt) | Link directory covering specs, guides, TypeScript docs, benchmarks and release notes. |

## Check the handler

- **Import Pinocchio through Blubber and authorise before growth** - Import `AccountView`, `Address` and entrypoints from `blubber::pinocchio_sdk` so versions can't diverge. Always pass the runtime `program_id` (treat instruction-data addresses as untrusted), and verify signers and stored authority (for example in `pinocchio::read_unchecked`) before calling `pinocchio::edit` with `Grow::Spare` or moving rent.
- **Pick checked vs unchecked explicitly and propagate errors with `?`** - `read` and `edit` scan all used bytes up front on both host slices and Pinocchio; `read_unchecked` and `edit_unchecked` check the 12-byte header and minimum length only and require a known Blubber writer history. Drop borrows before any Cross-Program Invocation (CPI), reopen with checked `read` or `edit` if the callee could have modified the account, and return errors with `?` so earlier writes roll back on-chain.
- **Use `Grow::Spare`, explicit `trim`/`close`, and check SBF stack** - `Grow::None` rejects edits that outgrow spare bytes; `Grow::Spare { bytes, payer }` resizes only when `data_len - used_len < bytes` (PDA seeds passed to `create` or `Payer::Pda` must end with the bump byte). Neither dropping a handle nor shrinking a collection resizes the account automatically: call `pinocchio::trim` to shrink and refund, and `pinocchio::close` to drain and close. Check `cargo build-sbf` logs for stack-frame warnings (Solana's 4,096 B SBF hardware limit; this repo enforces 3,840 B).

## Test the handler

A handler is ready only when every applicable check passes:

1. Confirm every growing path authenticates before `Grow::Spare`, every refund path calls `pinocchio::trim`, and every fallible call propagates errors with `?`.
2. Run tests covering valid state, wrong owner, bad signer, malformed bytes (on checked loads) and closed zero-lamport accounts, and confirm every test passes.
3. For Solana SBF programs, run `cargo build-sbf` and confirm zero stack-frame warnings in the build log.
