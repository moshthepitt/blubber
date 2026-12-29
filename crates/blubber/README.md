# `blubber`

Growable lists, strings, maps and sets inside one Solana account (`&mut [u8]`). Edited in place with no heap allocator and no `unsafe`, backed by a Verus-verified byte engine.

- **0 `unsafe` across every published crate:** 429 Verus proofs (`--no-cheating`), 100 Kani harnesses, and 6-shard Miri (Stacked and Tree Borrows).
- **Built for Solana's 32 KiB heap:** 16 of 18 benchmark ops pass at 1,000 items (0 B heap on fixed and single-item ops, vs Borsh's 5/18 with 13 out-of-memory failures).
- **Works in any framework:** use inside **Anchor** (`try_borrow_mut_data()?`), **Pinocchio 0.12** (`blubber::pinocchio`), or any `&mut [u8]` slice.

## What this crate gives you

Put `#[blubber::account]` on a Rust struct to read and edit fields straight inside raw account bytes: no whole-account deserialisation, no fixed-size slot guesswork, and no extra PDA (program-owned address) per map entry.

The default `derive` feature exports `#[blubber::account]`, `#[blubber::record]` (including `(fixed)` and `(fixed, padded)`), and `#[blubber::newtype]`. Three unified collections auto-specialise to packed flat storage for fixed types and 32-item chunked storage for variable types: `List<T>`, `Map<K, V>`, and `Set<K>`, alongside `[T; N]` (`N >= 1`), `Str`, `Option<T>`, and `FixedOption<T>`. Maps and sets use uniform `&key` lookups and edits (`get(&key)`, `upsert(&key, val)`, `remove(&key)`, `contains(&key)`), fixed collections support `get_disjoint_mut` with zero `unsafe`, and `OptionMut` accepts values directly via `set(Some(v))` and `set_some(v)`.

Apache-2.0 licence; no external audit yet. See [release status](https://github.com/moshthepitt/blubber/blob/main/README.md#release-status), [benchmarks](https://github.com/moshthepitt/blubber/blob/main/benchmarks/COMPARE.md), and [proof scope](https://github.com/moshthepitt/blubber/blob/main/ASSURANCE.md#production-proofs-and-bounds).

## Install

`no_std` with no heap allocator by default; Rust 1.89+.

```bash
cargo add blubber --features pinocchio   # Pinocchio 0.12 programs
cargo add blubber                        # Anchor or plain &mut [u8] handlers
```

- **`derive` (default):** `#[blubber::account]`, `#[blubber::record]`, `#[blubber::newtype]`.
- **`pinocchio`:** Pinocchio 0.12 adapter (`blubber::pinocchio::{create, account, account_readonly, edit_pair}`, `Grow`, `Payer`, `StateAuth`, `RefundPolicy`, concrete `Result<R, ProgramError>` closures), guards (`blubber::guard`), `blubber::entrypoint!`, and `blubber::pinocchio_sdk`.
- **`alloc`:** host-side `blubber::export_schema_json` for `blubber-codegen`.

## Try it on the host

```rust
use blubber::prelude::*;

#[blubber::account]
pub struct Vault {
    pub authority: Address,
    pub balances: Map<Address, u64>,
    pub notes: List<Str>,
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
