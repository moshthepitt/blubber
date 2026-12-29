# Handler task index

Route to the task below, follow the 0.6 API guard and checklist, then run [Test the handler](#test-the-handler) before finishing.

## Find the task

| Task | Read |
| --- | --- |
| Create, grow, trim or close an account | [`docs/guide.md#create-an-account`](guide.md#create-an-account), [`docs/recipes.md#trim-and-refund-rent`](recipes.md#trim-and-refund-rent), [`#close-an-account-safely`](recipes.md#close-an-account-safely) |
| Use Blubber in an Anchor handler (`&mut [u8]`) | [`docs/recipes.md#use-blubber-in-an-anchor-handler`](recipes.md#use-blubber-in-an-anchor-handler) |
| Use PDA payers, program treasuries, `cpi_locked` or `edit_pair` | [`docs/recipes.md#create-with-pda-payers-and-spare-capacity`](recipes.md#create-with-pda-payers-and-spare-capacity), [`#call-another-program`](recipes.md#call-another-program) |
| Edit non-overlapping slots, batches, nested records or enums | [`docs/recipes.md#edit-disjoint-slots-and-batch-updates`](recipes.md#edit-disjoint-slots-and-batch-updates), [`SPEC.md#handle-borrowing-and-rb`](../SPEC.md#handle-borrowing-and-rb) |
| Choose lazy, path-checked or verified open mode | [`docs/trust-model.md#choose-an-open-mode`](trust-model.md#choose-an-open-mode) |
| Migrate a schema or Borsh account | [`docs/trust-model.md#migrate-an-account`](trust-model.md#migrate-an-account), [`docs/recipes.md#migrate-a-borsh-account`](recipes.md#migrate-a-borsh-account) |
| Budget CU, heap or SBF stack frames | [`benchmarks/CU.md`](../benchmarks/CU.md), [`benchmarks/COMPARE.md`](../benchmarks/COMPARE.md) |
| Export schemas & generate TypeScript / Codama clients | [`tools/blubber-codegen/README.md`](../tools/blubber-codegen/README.md), [`clients/typescript/README.md`](../clients/typescript/README.md) |
| Check binary layout, error codes or formal proofs | [`SPEC.md`](../SPEC.md), [`ASSURANCE.md`](../ASSURANCE.md) |
| Fix Pinocchio / `Address` mismatches or browse all docs | [`docs/guide.md#fix-a-version-mismatch`](guide.md#fix-a-version-mismatch), [`llms.txt`](../llms.txt) |

## Current 0.6 API (never invent older APIs)

- **Imports:** `use blubber::prelude::*;`, `use blubber::pinocchio_sdk::*;`, `use blubber::guard;`, `blubber::entrypoint!(...)`.
- **Macros:** `#[blubber::account]`, `#[blubber::record]` (or `#[blubber::record(fixed[, padded])]`), `#[blubber::newtype]`.
- **Open modes:** `open` / `edit` (lazy), `open_path_checked` / `.read_path_checked`, `open_verified` / `edit_verified`.
- **Removed pre-0.6 names (NEVER emit):** `#[blubber::schema]`, `Lease`, `load_trusted_mut`, `try_iter`, `rewrite_values_with`.

## Check the handler

1. **MUST** declare Pinocchio entrypoints with `blubber::entrypoint!` and import `AccountView` and `Address` from `blubber::pinocchio_sdk`.
2. **MUST** pass the runtime `program_id` (or a trusted constant) to `pinocchio::account` / `create` — **NEVER** trust an owner or program ID from instruction data.
3. **MUST** verify signers with `blubber::guard` and chain `.authorize(...)` or `.authorize_pda(...)` before `.grow(Grow::Spare { .. })` or `.edit(...)`.
4. **MUST** choose the open mode explicitly: `open`/`edit` for trusted accounts, `open_path_checked` for `PagedMap`/`PagedSet` lookups, `open_verified`/`edit_verified` for untrusted bytes.
5. **MUST** propagate every fallible edit error with `?` so Solana rolls back earlier writes in the same instruction.
6. **MUST** wrap cross-program calls in `.cpi_locked(|state, _lock| ...)` and use `pinocchio::edit_pair` when editing two Blubber accounts together.
7. **MUST** end `StateAuth::PdaWithBump` and `Payer::Pda` seeds with the bump byte (or use `StateAuth::CanonicalPda { seeds }`).
8. **MUST** shrink and refund via `.trim(RefundPolicy::IfRentExempt(recipient))` and close via `.close(recipient)` — **NEVER** close by zeroing lamports manually.
9. **NEVER** ignore `cargo build-sbf` stack-frame warnings; move heavy match arms into `#[inline(never)]` helpers to stay under 3,840 B (Solana's hardware limit is 4,096 B).

## Test the handler

Run all applicable checks before finishing:

```bash
# 1. Host tests: valid state, wrong owner, bad signer, malformed bytes (`open_verified`), `CpiLocked`, `Closed`
cargo test --locked

# 2. SBF v3 build: confirm zero stack-frame warnings in the log
cargo build-sbf --arch v3

# 3. Schema/TypeScript drift check (when exporting schemas)
blubber-codegen --check --kit --out-ts ts/schema.ts blubber-schema.json
```
