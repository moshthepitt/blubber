# Handler task index

Start with your handler's task below, then run both [Check the handler](#check-the-handler) and [Test the handler](#test-the-handler) before you finish.

## Find the task

| Task | Read | Trap |
| --- | --- | --- |
| Create or allocate an account | [guide](guide.md#create-an-account), [recipes](recipes.md#create-with-pda-payers-and-spare-capacity) | Use `StateAuth::CanonicalPda { seeds }` for canonical bump derivation, or include the bump byte at the end of `StateAuth::PdaWithBump` and `Payer::Pda` seeds. |
| Authorise and grow an account | [guide](guide.md#grow-the-queue), [recipes](recipes.md#grow-an-indexed-string-list) | Chain `pinocchio::account().authorize(...)?.grow(Grow::Spare { .. })?.edit(...)` so unauthorised callers fail before any resize or rent CPI. |
| Shrink and refund rent | [recipes](recipes.md#trim-and-refund-rent) | Shrinking collections frees logical bytes only; call `.trim(RefundPolicy::IfRentExempt(recipient))` to shrink and refund without failing on 0-lamport recipients. |
| Close an account | [recipes](recipes.md#close-an-account-safely) | Always close via `.close(recipient)` so the permanent `[0xFF; 8]` + `FLAG_CLOSED` tombstone is written before lamports drain. |
| Pay rent from a program-owned treasury | [recipes](recipes.md#pay-from-a-program-owned-treasury) | Authenticate and debit the treasury first, then pass `Payer::Prepaid`. |
| Use Blubber with Anchor (`&mut [u8]`) | [recipes](recipes.md#use-blubber-in-an-anchor-handler) | Borrow `account_info.try_borrow_mut_data()?` and call `T::init`, `T::open` / `T::open_verified`, or `T::edit` directly. |
| Choose lazy, path-checked or checked open | [trust model](trust-model.md#choose-a-load) | `open` / `edit` check the 16-byte header (`O(1)`); `open_path_checked` checks the B+tree root-to-leaf path (`O(log n)`); `open_verified` / `edit_verified` scan all used bytes (`O(n)`). |
| Edit two accounts at once | [recipes](recipes.md#call-another-program) | Use `pinocchio::edit_pair::<A, B>(a, b, program_id, \|mut a, mut b\| ...)` for built-in distinctness, owner and lock checks on both accounts. |
| Update multiple fixed slots or map entries at once | [recipes](recipes.md#edit-disjoint-slots-and-batch-updates) | Call `get_disjoint_mut` on `FlatList<T: Fixed>` or `FlatMap<K, V: Fixed>`; duplicate indices or keys return `ErrorKind::DuplicateIndex`. |
| Edit nested records or enum variants in place | [SPEC.md](../SPEC.md#handle-borrowing-and-rb) | Nested descent consumes `self`; call `.rb()` first if you still need the parent handle. Variable enums provide `as_<variant>_mut()`. |
| Call another program (CPI) safely | [recipes](recipes.md#call-another-program) | Use `.cpi_locked(\|state, _lock\| ...)` so `FLAG_CPI_LOCK` blocks reentrancy, the data borrow drops during CPI, and `open_verified` runs on return. |
| Migrate or evolve a schema | [trust model](trust-model.md#migrate-an-account), [recipes](recipes.md#migrate-a-borsh-account) | Use `blubber::transform::{migrate_from_prefix, write_migrated_slice, transform_in_place}`; `wire_name` is hashed by default (override with `#[blubber(wire_name = "...")]`). |
| Fix Pinocchio or Address type errors | [guide](guide.md#fix-a-version-mismatch) | Declare entrypoints with `blubber::entrypoint!` and import `AccountView` and `Address` from `blubber::pinocchio_sdk`. |
| Budget CU, heap or SBF stack | [performance](performance.md#budget-growth-and-memory) | Move large match arms or helpers into `#[inline(never)]` functions to stay under 3,840 B, and treat stack-frame warnings in `cargo build-sbf` logs as failures. |
| Export schema JSON and generate TS | [blubber-codegen](../tools/blubber-codegen/README.md), [blubber-client](../clients/typescript/README.md) | Enable `alloc` on the host, export `&[MyAccount::EXPORT]` via `blubber::export_schema_json` and verify `blubber-codegen --check` in CI. |
| Browse the full repo docs map | [llms.txt](../llms.txt) | Link directory covering specs, guides, TypeScript docs, benchmarks and release notes. |

## Check the handler

- **Import Pinocchio through Blubber and authorise before growth** - Declare your entrypoint with `blubber::entrypoint!` and import `AccountView` and `Address` from `blubber::pinocchio_sdk` so versions can't diverge. Always pass the runtime `program_id` (treat instruction-data addresses as untrusted), verify signers via `blubber::guard`, and chain `.authorize(...)` or `.authorize_pda(...)` on `pinocchio::account` before `.grow(Grow::Spare { .. })` so unauthorised callers fail before any resize or rent transfer.
- **Pick your open mode explicitly, lock across CPIs, and propagate errors with `?`** - `open` and `edit` open lazily (`O(1)` 16-byte header check plus checked field access); use `open_path_checked` for `O(log n)` root-to-leaf checks on `PagedMap`/`PagedSet`, and `open_verified`/`edit_verified` when bytes may come from an untrusted writer. Use `.cpi_locked(...)` around Cross-Program Invocations (CPIs) to set `FLAG_CPI_LOCK` and automatically run `open_verified` on return, and propagate errors with `?` so earlier writes roll back on-chain.
- **Use `Grow::Spare`, explicit `trim`/`close`, and check SBF stack** - `Grow::None` rejects edits that outgrow spare bytes; `Grow::Spare { bytes, payer }` resizes only when `data_len - used_len < bytes` (use `StateAuth::CanonicalPda` or bump-terminated `StateAuth::PdaWithBump` / `Payer::Pda`). Neither dropping a handle nor shrinking a collection resizes the account automatically: call `.trim(RefundPolicy::IfRentExempt(recipient))` to shrink and refund safely, and `.close(recipient)` to write a permanent `[0xFF; 8]` tombstone before draining lamports. Check `cargo build-sbf` logs for stack-frame warnings (Solana's 4,096 B SBF hardware limit; this repo enforces 3,840 B).

## Test the handler

A handler is ready only when every applicable check passes:

1. Confirm every growing path chains `.authorize(...)` / `.authorize_pda(...)` before `.grow(Grow::Spare { .. })`, every refund path calls `.trim(...)`, every close path calls `.close(...)`, and every fallible call propagates errors with `?`.
2. Run tests covering valid state, wrong owner, bad signer, malformed bytes (on `open_verified`), CPI reentrancy (`CpiLocked`) and closed accounts (`Closed`), and confirm every test passes.
3. For Solana SBF programs, run `cargo build-sbf` and confirm zero stack-frame warnings in the build log.
