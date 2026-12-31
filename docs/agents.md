# Handler task index

Route to the task below, follow the 0.8 API guard and checklist, then run [Test the handler](#test-the-handler) before finishing.

## Find the task

| Task | Read |
| --- | --- |
| Create, reserve, grow, trim or close an account | [`docs/guide.md#create-an-account`](guide.md#create-an-account), [`docs/recipes.md#trim-and-refund-rent`](recipes.md#trim-and-refund-rent), [`#close-an-account-safely`](recipes.md#close-an-account-safely) |
| Define typed instruction payloads (Rust + TS + Codama) | [`docs/recipes.md#typed-instruction-payloads-with-blubberrecord`](recipes.md#typed-instruction-payloads-with-blubberrecord) |
| Use Blubber in an Anchor handler (`&mut [u8]`) | [`docs/recipes.md#use-blubber-in-an-anchor-handler`](recipes.md#use-blubber-in-an-anchor-handler) |
| Use PDA payers, `cpi_locked` (1..=4 handles), or multi-account edits | [`docs/recipes.md#create-with-pda-payers-and-spare-capacity`](recipes.md#create-with-pda-payers-and-spare-capacity), [`#call-another-program`](recipes.md#call-another-program) |
| Edit non-overlapping slots, batches, nested records or enums | [`docs/recipes.md#edit-disjoint-slots-and-batch-updates`](recipes.md#edit-disjoint-slots-and-batch-updates), [`SPEC.md#handle-borrowing-and-rb`](../SPEC.md#handle-borrowing-and-rb) |
| Choose lazy vs explicit `verify` | [`docs/trust-model.md#choose-an-open-mode`](trust-model.md#choose-an-open-mode) |
| Migrate a schema or legacy account (stale-byte-proof) | [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account), [`docs/recipes.md#migrate-a-borsh-account`](recipes.md#migrate-a-borsh-account) |
| Budget CU, heap or SBF stack frames | [`benchmarks/CU.md`](../benchmarks/CU.md), [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md) |
| Export schemas & generate TypeScript / Codama clients | [`tools/blubber-codegen/README.md`](../tools/blubber-codegen/README.md), [`clients/typescript/README.md`](../clients/typescript/README.md) |
| Check binary layout, error codes or formal proofs | [`SPEC.md`](../SPEC.md), [`ASSURANCE.md`](../ASSURANCE.md) |
| Fix Pinocchio / `Address` mismatches or browse all docs | [`docs/guide.md#fix-a-version-mismatch`](guide.md#fix-a-version-mismatch), [`llms.txt`](../llms.txt) |

## Current 0.8 API (never invent older APIs)

- **Imports:** `use blubber::prelude::*;`, `use blubber::pinocchio::{self, Handle, Payer};`, `use blubber::pinocchio_sdk::*;`, `use blubber::guard::{self, IxCursor};`, `blubber::entrypoint!(...)`.
- **Macros (opt-in `verus` flag):** `#[blubber::account([verus])]`, `#[blubber::record(fixed[, padded][, verus])]`, `#[blubber::newtype([verus])]`, plus `#[blubber(var[, min_size = N])]` for aliased variable fields under `verus`.
- **Collections (3 types):** `List<T>`, `Map<K, V>`, `Set<K>`. Use uniform `&key` (`get(&key)`, `contains_key(&key)`, `insert(&key, val)`, `upsert(&key, val)`, `remove(&key)`, `at_mut(&key)`, `contains(&key)`, `binary_search(&key)`, `at_mut_by_index(idx)`).
- **Separate `verify` call (no `*_verified` variants):** `A::verify(&bytes)?` then `A::open(&bytes)?` / `A::edit(&mut bytes, ...)?;`, `pinocchio::verify::<A>(view, program_id)?`, `handle.verify()?`.
- **Persistent `Handle<'a, A>` (`40 B`):**
  - Open ONCE with mandatory auth: `let mut handle = pinocchio::open::<A>(state, program_id, |view| { ... })?;`
  - Create atomically: `let mut handle = pinocchio::create::<A>(state, program_id, payer, reserve, pda_seeds_no_bump, init)?;`
  - Read-only: `pinocchio::read::<A, _>(state, program_id, |view| ...)?`
  - Edit and resize: `handle.edit(|mut acc| ...)` / `handle.edit_grow(payer, |mut acc| ...)` (and `edit_bytes` / `edit_grow_bytes` for Verus `&mut [u8]` functions); `handle.reserve(spare, payer)` / `handle.trim(Option<&mut AccountView>) -> Result<u64, ProgramError>`.
  - Lifecycle: `handle.migrate::<New>(payer, |old_prefix| Ok(new_prefix))`, `handle.close(recipient)`, `handle.tombstone(recipient)`.
  - CPI lock (1 to 4 handles, same or different account types): `pinocchio::cpi_locked(&mut vault, |[view]| ...)` or `pinocchio::cpi_locked((&mut vault, &mut pool), |[vault_view, pool_view]| ...)`.
- **Domain-agnostic `blubber::guard` (`7` guards + `decode_ix` + `IxCursor`):** `require_signer`, `require_writable`, `require_authority`, `require_distinct(&[&Address])`, `require_program`, `require_pda(&Address, pid, seeds, bump)`, `require_canonical_pda(&Address, pid, seeds) -> Result<u8, ProgramError>`, and `guard::decode_ix::<Ix>(data)` for zero-heap validated `#[blubber::record]` instruction enums (with `Schema::{decode_slice, encode_slice, encode_vec}` and `ListRef<u8>::as_slice()`). For ad-hoc byte parsing, `IxCursor::take::<T: Fixed>()` parses any fixed scalar/address/record/newtype. For SPL Token / Token-2022 accounts, use Anza's `pinocchio-token` / `pinocchio-token-2022` directly.
- **TypeScript (`blubber-client` 0.8.1):** `b.list(...)`, `b.map(...)`, `b.set(...)`; every standalone schema exposes `.encode`, `.decode`, `.tryDecode`, and `.codec` (`@solana/codecs` / Codama compatible); `blubber-client/kit` adds opt-in `kitInstruction(schema, programAddress)` (`build`, `decode`, `tryDecode`, checking `programAddress` before decoding); `blubber::export_schema_json_with_types` exports standalone types alongside accounts; lazy `view` / `viewAccount` by default; `viewVerified` / `viewAccountVerified` for full upfront scan; `kitRegistry.fetchProgram` filters tombstones by default (`includeClosed?: false`).
- **Removed legacy names (NEVER emit):** `.skip_auth()`, `RefundPolicy`, `StateAuth`, `Grow`, `pinocchio::account(`, `pinocchio::account_readonly(`, `edit_pair`, `open_verified`, `edit_verified`, `parse_spl_token_account_bytes`, `check_spl_token_account`, `transform_in_place`, `write_migrated_slice`, `#[blubber::schema]`, `Lease`.

## Check the handler

1. **MUST** declare Pinocchio entrypoints with `blubber::entrypoint!` and import `AccountView` and `Address` from `blubber::pinocchio_sdk`.
2. **MUST** pass the runtime `program_id` (or a trusted constant) to `pinocchio::open` / `create` / `read` / `verify`. **NEVER** trust an owner or program ID from instruction data.
3. **MUST** open every mutable account ONCE via `pinocchio::open::<A>(state, program_id, |view| { ... })` with real authorization checks inside the closure; never re-open without auth.
4. **MUST** use `handle.edit_grow(payer, ...)` for elastic variable-sized mutations (avoiding manual spare-byte mistakes and resize failures when chunks grow past 32 KiB) and `handle.trim(Some(recipient))` / `handle.trim(None)` after CPIs.
5. **MUST** wrap EVERY cross-program call while holding any `Handle` inside `pinocchio::cpi_locked` (1 to 4 handles), which checks that handles are distinct and re-validates every header before unlocking any handle.
6. **MUST** validate SPL Token accounts via Anza's `pinocchio_token::state::Account::from_account_view` (checking `AccountState::Initialized`, `mint`, `owner`, and rejecting `has_delegate() || has_close_authority()` on vaults).
7. **MUST** propagate every fallible edit error with `?` so Solana rolls back earlier writes atomically.
8. **MUST** close accounts via `handle.close(recipient)` or `handle.tombstone(recipient)`. **NEVER** close by zeroing lamports manually.
9. **NEVER** ignore `cargo build-sbf` stack-frame warnings; keep handlers decomposed with `#[inline(never)]` under the `3,840 B` gate (hardware limit `4,096 B`).

## Test the handler

Run all applicable checks before finishing:

```bash
# 1. Host tests: valid state, wrong owner, bad signer, malformed bytes (`A::verify`), `CpiLocked`, `Closed`
cargo test --locked

# 2. SBF v3 & v0 builds: confirm zero stack-frame warnings and <= 3,840 B max frame
cargo build-sbf --arch v3

# 3. Schema/TypeScript drift check (when exporting schemas)
blubber-codegen --check --kit --out-ts ts/schema.ts blubber-schema.json
```
