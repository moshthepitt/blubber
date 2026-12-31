# `blubber-derive`

Procedural macros for [Blubber](https://github.com/moshthepitt/blubber/blob/main/README.md), generating typed readers, in-place editors, and opt-in Verus-verified stateless `&mut [u8]` methods over Solana account bytes. Most programs use these macros through `blubber`'s default `derive` feature rather than depending on this crate directly.

## Macros at a glance

| Macro | Use for | What it generates |
| --- | --- | --- |
| `#[blubber::account]` | Top-level Solana account (optional `namespace`, `semantic_epoch`, `discriminator`, `verus`) | `Vault`, `VaultInit<'a>`, `VaultPrefix`, `VaultRef<'a>`, `VaultMut<'a>`, `Account` impl, host-only export metadata (stripped on Solana SBF), and stateless Verus `&mut [u8]` accessors/specs when `verus` is set |
| `#[blubber::record]` | Variable-width struct or `#[repr(u8)]` enum (nested fields or standalone typed instruction payloads) | `Entry`, `EntryInit<'a>`, `EntryRef<'a>`, `EntryMut<'a>`, plus `as_<variant>_mut()` in-place variant editors for enums |
| `#[blubber::record(fixed)]` / `(fixed, padded)` | Fixed-width struct (concrete or generic) or fixed `#[repr(u8)]` enum (`<= 128 B`) packed with zero Rust padding (optional `verus`) | Implements `Fixed` and `Schema` (plus `blubber_core::codec::WireFixed` when `verus` is set) directly on your type |
| `#[blubber::newtype]` | Distinct typed fixed wrapper (optional `repr = T`, `epoch`, `wire_name`, `no_key`, `verus`) | Implements `Fixed` (plus `Key` / `FixedKey` unless `no_key` is set, and `WireFixed` / `WireKey` under `verus`) with its own distinct account identity |

Field names and enum variant names hash into the account's 8-byte discriminator by default. Add `#[blubber(wire_name = "old_name")]` to keep the same wire identity when renaming a Rust field or variant, and `#[blubber(var[, min_size = N])]` on aliased variable fields inside `verus` schemas. See [define a schema](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#define-a-schema).

## Usage

Add [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#install) with its default `derive` feature. It re-exports `account`, `record` and `newtype` alongside the traits their expanded code requires.

If you invoke `blubber_derive` directly, keep `blubber` in `Cargo.toml` so macro expansion can resolve `blubber` items. See the [crate rustdoc](https://docs.rs/blubber-derive/0.8.1/blubber_derive/) and [`blubber::example_generated`](https://docs.rs/blubber/0.8.1/blubber/example_generated/index.html) for expanded output.
