# `blubber`

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). Edited in place with no heap allocator and no `unsafe`, backed by a Verus-verified byte engine.

- **0 `unsafe` across every published crate** - 669 Verus proofs (`--no-cheating`) and 102 Kani harnesses in `blubber-core`.
- **Built for Solana's 32 KiB heap** - 16 of 18 benchmark ops pass at 1,000 items (0 B heap on fixed and single-item ops, vs Borsh's 5/18 with 13 out-of-memory failures).
- **Works in any framework** - use inside **Anchor** (`try_borrow_mut_data()?`), **Pinocchio 0.12** (`blubber::pinocchio`), or any `&mut [u8]` slice.

## What this crate gives you

Put `#[blubber::account]` on a Rust struct to read and edit fields straight inside raw account bytes - no whole-account deserialisation, no fixed-size slot guesswork, and no extra PDA (program-owned address) per map entry.

The default `derive` feature exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`. Collections cover `FlatList<T>` (`List<T>`), `ChunkedList<T, B = 32>`, `FlatMap<K, V>`, `PagedMap<K, V, P = 2048>` (`Map<K, V>`, fixed or `Str` keys), `FlatSet<K>`, `PagedSet<K, P = 2048>` (`Set<K>`), and `[T; N]` (`N >= 1`), plus `get_disjoint_mut` for borrowing multiple fixed entries mutably with zero `unsafe`.

Apache-2.0 licence; no external audit yet. See [release status](https://github.com/moshthepitt/blubber/blob/main/README.md#release-status), [benchmarks](https://github.com/moshthepitt/blubber/blob/main/benchmarks/COMPARE.md), and [proof scope](https://github.com/moshthepitt/blubber/blob/main/ASSURANCE.md#production-proofs-and-bounds).

## Install

`no_std` with no heap allocator by default; Rust 1.89+.

```bash
cargo add blubber --features pinocchio   # Pinocchio 0.12 programs
cargo add blubber                        # Anchor or plain &mut [u8] handlers
```

- **`derive`** (default) - `#[blubber::account]`, `#[blubber::record]`, `#[blubber::newtype]`.
- **`pinocchio`** - Pinocchio 0.12 adapter (`blubber::pinocchio::{create, account, account_readonly, edit_pair}`, `Grow`, `Payer`, `StateAuth`, `RefundPolicy`), guards (`blubber::guard`), `blubber::entrypoint!`, and `blubber::pinocchio_sdk`.
- **`alloc`** - host-side `blubber::export_schema_json` for `blubber-codegen`.

## Try it on the host

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub balances: FlatMap<Address, u64>,
    pub notes: ChunkedList<Str>,
}

fn main() -> blubber::Result<()> {
    let (alice, bob) = (Address::new_from_array([1; 32]), Address::new_from_array([2; 32]));
    let mut data = [0u8; 512];
    Vault::init(&mut data, VaultInit { authority: alice, balances: &[(alice, 1_000), (bob, 0)], notes: &[] })?;
    Vault::edit(&mut data, |mut vault| {
        let mut balances = vault.balances();
        let [mut from, mut to] = balances.get_disjoint_mut([&alice, &bob])?;
        from.set(from.get() - 100);
        to.set(to.get() + 100);
        vault.notes().push("settled")
    })?;
    let view = Vault::open_verified(&data)?;
    assert_eq!(view.balances()?.get(&bob)?, Some(100));
    assert_eq!(view.notes()?.get(0)?, Some("settled"));
    Ok(())
}
```

## Next steps

- **Anchor:** [Use Blubber in an Anchor handler](https://github.com/moshthepitt/blubber/blob/main/docs/recipes.md#use-blubber-in-an-anchor-handler)
- **Pinocchio:** [Create an account](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#create-an-account)
- **Open modes:** [Choose an open mode](https://github.com/moshthepitt/blubber/blob/main/docs/trust-model.md#choose-an-open-mode)
- **TypeScript:** [`blubber-client`](https://github.com/moshthepitt/blubber/blob/main/clients/typescript/README.md)
- **Coding agents & handler checklist:** [`docs/agents.md`](https://github.com/moshthepitt/blubber/blob/main/docs/agents.md#find-the-task)
