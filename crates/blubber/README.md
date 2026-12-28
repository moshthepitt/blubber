# `blubber`

`blubber` is the main crate for Blubber, a Rust library for Solana programs that stores growable lists, strings, maps and sets inside one account (`&mut [u8]`) and edits them in place through a Verus-verified byte engine.

## What this crate gives you

Your program's state lives straight in the account's `&mut [u8]` slice without wrapper traits or tying your handlers to one framework. A borrowed `Ref` reads fixed fields at compile-time offsets and variable fields directly from the bytes. A `Mut` handle edits collections in place without decoding the account into owned `Vec`s.

By default, `blubber` enables the `derive` feature and re-exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`. Collections include `FlatList<T>` (`List<T>`), `ChunkedList<T, B = 32>`, `FlatMap<K, V>`, `PagedMap<K, V, P = 2048>` (`Map<K, V>`, supporting both fixed and `Str` keys), `FlatSet<K>`, and `PagedSet<K, P = 2048>` (`Set<K>`). Any `[T; N]` (`N >= 1`) implements `Fixed` and `Schema` for any `T: Fixed`. `get_disjoint_mut` lends `N` non-overlapping mutable slots on fixed `FlatList` and `FlatMap` with zero `unsafe`.

`blubber` is under the Apache-2.0 licence; see [release status](https://github.com/moshthepitt/blubber/blob/v0.6.0/README.md#release-status). For benchmark methodology and comparisons, see [the comparison](https://github.com/moshthepitt/blubber/blob/v0.6.0/benchmarks/COMPARE.md).

## Install

`blubber` is `no_std` and keeps allocation opt-in. The minimum supported Rust version is 1.89.0.

For a Pinocchio 0.12 program, enable `pinocchio`:

```sh
cargo add blubber --features pinocchio
```

For Anchor or bare `&mut [u8]` handlers, the default features (`derive`) are enough:

```sh
cargo add blubber
```

Optional features:

- **`derive`** - Enabled by default; exports `#[blubber::account]`, `#[blubber::record]`, and `#[blubber::newtype]`.
- **`pinocchio`** - Pinocchio 0.12 adapter (`blubber::pinocchio::{create, account, account_readonly, edit_pair}`, `Grow`, `Payer`, `StateAuth`, `RefundPolicy`), built-in security guards (`blubber::guard`), `blubber::entrypoint!`, and `blubber::pinocchio_sdk` re-exports.
- **`alloc`** - Host-side schema JSON export (`blubber::export_schema_json`) for `blubber-codegen`.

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
    Scores::edit(&mut bytes, |mut s| s.values().push(5))?;
    let view = Scores::open_verified(&bytes)?;
    assert_eq!(view.values()?.get(2)?, Some(5));
    Ok(())
}
```

For a Pinocchio handler, see [create an account](https://github.com/moshthepitt/blubber/blob/v0.6.0/docs/guide.md#create-an-account) and [choose a load](https://github.com/moshthepitt/blubber/blob/v0.6.0/docs/trust-model.md#choose-a-load). For Anchor handlers, see [use Blubber in an Anchor handler](https://github.com/moshthepitt/blubber/blob/v0.6.0/docs/recipes.md#use-blubber-in-an-anchor-handler). For TypeScript clients, see [`blubber-client`](https://github.com/moshthepitt/blubber/blob/v0.6.0/clients/typescript/README.md).

## Check the handler

Before you finish a handler, run through the checklist below. Full task routing is in [`docs/agents.md`](https://github.com/moshthepitt/blubber/blob/v0.6.0/docs/agents.md#find-the-task).

- **Import Pinocchio through Blubber and authorise before growth** - Declare your entrypoint with `blubber::entrypoint!` and import `AccountView` and `Address` from `blubber::pinocchio_sdk` so versions can't diverge. Always pass the runtime `program_id` (treat instruction-data addresses as untrusted), verify signers via `blubber::guard`, and chain `.authorize(...)` or `.authorize_pda(...)` on `pinocchio::account` before `.grow(Grow::Spare { .. })` so unauthorised callers fail before any resize or rent transfer.
- **Pick your open mode explicitly, lock across CPIs, and propagate errors with `?`** - `open` and `edit` open lazily (`O(1)` 16-byte header check plus checked field access); use `open_path_checked` for `O(log n)` root-to-leaf checks on `PagedMap`/`PagedSet`, and `open_verified`/`edit_verified` when bytes may come from an untrusted writer. Use `.cpi_locked(...)` around Cross-Program Invocations (CPIs) to set `FLAG_CPI_LOCK` and automatically run `open_verified` on return, and propagate errors with `?` so earlier writes roll back on-chain.
- **Use `Grow::Spare`, explicit `trim`/`close`, and check SBF stack** - `Grow::None` rejects edits that outgrow spare bytes; `Grow::Spare { bytes, payer }` resizes only when `data_len - used_len < bytes` (use `StateAuth::CanonicalPda` or bump-terminated `StateAuth::PdaWithBump` / `Payer::Pda`). Neither dropping a handle nor shrinking a collection resizes the account automatically: call `.trim(RefundPolicy::IfRentExempt(recipient))` to shrink and refund safely, and `.close(recipient)` to write a permanent `[0xFF; 8]` tombstone before draining lamports. Check `cargo build-sbf` logs for stack-frame warnings (Solana's 4,096 B SBF hardware limit; this repo enforces 3,840 B).
