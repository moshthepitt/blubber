# `blubber`

`blubber` is the main crate for Blubber, a Rust library for Solana programs that stores growable lists, strings and maps inside one account (`&mut [u8]`) and edits them in place through a Verus-checked byte splicer.

## What this crate gives you

Your program's state lives straight in the account's `&mut [u8]` slice without wrapper traits or tying your handlers to one framework. A borrowed view reads fixed fields at compile-time offsets and variable fields directly from the bytes. A generated session edits collections in place without decoding the account into owned `Vec`s.

By default, `blubber` enables the `derive` feature and re-exports `#[blubber::account]`, `#[blubber::record]`, `#[derive(blubber::Fixed)]` and the low-level `#[blubber::schema]` macro. Any `[T; N]` (`N > 0`) implements `Fixed` for any `T: Fixed`, and implements `Schema` when every bit pattern of `T` is valid (integers, `Address`, `[U; M]` or `#[derive(Fixed)]` structs where every field accepts all bit patterns). `fixed_mut().get_disjoint_mut([..])` lends `N` non-overlapping mutable slots by index or map key with no `unsafe`.

`blubber` is under the Apache-2.0 licence; see [release status](https://github.com/moshthepitt/blubber/blob/v0.5.0/README.md#release-status). Fixed-slot and single-item libraries can be faster on single-item lookups and edits; see [the comparison](https://github.com/moshthepitt/blubber/blob/v0.5.0/benchmarks/COMPARE.md).

## Install

`blubber` is `no_std` and keeps allocation opt-in. The minimum supported Rust version is 1.89.0.

For a Pinocchio program, enable `pinocchio`:

```sh
cargo add blubber --features pinocchio
```

For Anchor or bare `&mut [u8]` handlers, the default features (`derive`) are enough:

```sh
cargo add blubber
```

Optional features:

- **`derive`** - Enabled by default; exports `#[blubber::account]`, `#[blubber::record]`, `#[blubber::schema]` and `#[derive(blubber::Fixed)]`.
- **`pinocchio`** - Closure-scoped Solana runtime adapter (`blubber::pinocchio::{create, read, edit, read_unchecked, edit_unchecked, migrate_prefix, migrate, trim, close}`), `Grow`, `Payer` and `blubber::pinocchio_sdk` re-exports.
- **`alloc`** - `OwnedSchema` mirrors and JSON schema export (`blubber::meta::export_schema_json`).

## Try it on the host

Every account works straight on any `&mut [u8]` slice:

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Scores {
    pub values: List<u64>,
}

fn main() -> blubber::Result<()> {
    let mut bytes = [0u8; 128];
    let _used = Scores::init(&mut bytes, ScoresInit { values: &[3, 4] })?;
    Scores::edit(&mut bytes, |s| s.values().push(5))?;
    let view = Scores::read(&bytes)?;
    assert_eq!(view.values()?.get(2)?, Some(5));
    Ok(())
}
```

For a Pinocchio handler, see [create an account](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/guide.md#create-an-account) and [choose a load](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/trust-model.md#choose-a-load). For Anchor handlers, see [use Blubber in an Anchor handler](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/recipes.md#use-blubber-in-an-anchor-handler). For TypeScript clients, see [`blubber-client`](https://github.com/moshthepitt/blubber/blob/v0.5.0/clients/typescript/README.md).

## Check the handler

Before you finish a handler, run through the checklist below. Full task routing is in [`docs/agents.md`](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/agents.md#find-the-task).

- **Import Pinocchio through Blubber and authorise before growth** - Import `AccountView`, `Address` and entrypoints from `blubber::pinocchio_sdk` so versions can't diverge. Always pass the runtime `program_id` (treat instruction-data addresses as untrusted), and verify signers and stored authority (for example in `pinocchio::read_unchecked`) before calling `pinocchio::edit` with `Grow::Spare` or moving rent.
- **Pick checked vs unchecked explicitly and propagate errors with `?`** - `read` and `edit` scan all used bytes up front on both host slices and Pinocchio; `read_unchecked` and `edit_unchecked` check the 12-byte header and minimum length only and require a known Blubber writer history. Drop borrows before any Cross-Program Invocation (CPI), reopen with checked `read` or `edit` if the callee could have modified the account, and return errors with `?` so earlier writes roll back on-chain.
- **Use `Grow::Spare`, explicit `trim`/`close`, and check SBF stack** - `Grow::None` rejects edits that outgrow spare bytes; `Grow::Spare { bytes, payer }` resizes only when `data_len - used_len < bytes` (PDA seeds passed to `create` or `Payer::Pda` must end with the bump byte). Neither dropping a handle nor shrinking a collection resizes the account automatically: call `pinocchio::trim` to shrink and refund, and `pinocchio::close` to drain and close. Check `cargo build-sbf` logs for stack-frame warnings (Solana's 4,096 B SBF hardware limit; this repo enforces 3,840 B).
