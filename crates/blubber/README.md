# `blubber`

`blubber` is the main crate for Blubber, a Rust library for Solana programs that stores growable lists, strings and maps inside one account and edits them in place.

## What this crate gives you

Your program's state lives in the account's byte slice. A borrowed view reads those bytes while the borrow is live, copying scalars and borrowing strings. A generated editor appends, updates and prunes collections directly in the account bytes without decoding the account into owned `Vec`s.

By default, `blubber` enables the `derive` feature and re-exports `#[blubber::schema]` and `#[derive(blubber::Fixed)]`. `#[blubber::schema]` generates initialisers, readers and editors. `#[derive(Fixed)]` packs fixed-width structs and enums without Rust struct padding.

`blubber` 0.3.0<!-- num:release.blubber.version --> is Apache-2.0 licensed; see [release status](https://github.com/moshthepitt/blubber/blob/main/README.md#release-status). Fixed-slot and single-item libraries can be faster on single-item lookups and edits; see [the comparison](https://github.com/moshthepitt/blubber/blob/main/benchmarks/COMPARE.md).

## Install

`blubber` is `no_std` and keeps allocation opt-in. The minimum supported Rust version is 1.89.0<!-- num:release.rust.minimum -->.

For a Pinocchio program, enable `pinocchio`:

```sh
cargo add blubber@0.3.0 --features pinocchio
```
<!-- num-fence:{"1": "cargo add blubber@{{num:release.blubber.version}} --features pinocchio"} -->

```toml
[dependencies]
blubber = { version = "0.3.0", features = ["pinocchio"] }
```
<!-- num-fence:{"2": "blubber = { version = \"{{num:release.blubber.version}}\", features = [\"pinocchio\"] }"} -->

Optional features:

- `derive` (default): `#[blubber::schema]` and `#[derive(blubber::Fixed)]`.
- `pinocchio`: on-chain account creation, rent funding, headroom sizing, safe closing and `blubber::pinocchio_sdk` re-exports.
- `alloc`: `VecStore`, owned mirror conversions, `Headroom::OnDemand` and heap-staged map rewrites.
- `verify-on-load` (final programs only): turns lazy loads into full scans.
- `max-depth-16` (final programs only): raises nested schema depth from 8 to 16 without changing account bytes.

## Try it on the host

`SliceStore` wraps a mutable byte slice for off-chain tests and tools (`VecStore` wraps a growable `Vec<u8>` with `alloc`):

<!-- code:host-round-trip -->
```rust
use blubber::{List, SliceStore};

#[blubber::schema(account)]
struct Scores { values: List<u64> }

let mut bytes = [0; 128];
let mut store = SliceStore::new(&mut bytes);
let mut scores = Scores::initialize(&mut store, ScoresInit { values: &[3, 4] })?;
scores.values_mut().push(5)?;
let receipt = scores.commit()?;
let scores = Scores::load(&bytes[..receipt.used_len as usize])?;
assert_eq!(scores.values().try_get(2)?, Some(5));
```

For a Pinocchio handler, see [create an account](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#create-an-account) and [choose a load](https://github.com/moshthepitt/blubber/blob/main/docs/trust-model.md#choose-a-load). For TypeScript clients, see [`blubber-client`](https://github.com/moshthepitt/blubber/blob/main/clients/typescript/README.md).

## Check the handler

Before you finish a handler, run through the checklist below. Full task routing is in [`docs/agents.md`](https://github.com/moshthepitt/blubber/blob/main/docs/agents.md#find-the-task).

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
