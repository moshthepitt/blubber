# `blubber-derive`

Procedural macros for [Blubber](https://github.com/moshthepitt/blubber/blob/main/README.md), generating typed readers and in-place editors over Solana account bytes (`&mut [u8]`). Most programs use these macros through `blubber`'s default `derive` feature rather than depending on this crate directly.

## Macros at a glance

| Macro | Use for | What it generates |
| --- | --- | --- |
| `#[blubber::account]` | Top-level Solana account (optional `namespace`, `semantic_epoch`, `discriminator`) | `Foo`, `FooInit<'a>`, `FooRef<'a>`, `FooMut<'a>`, `Account` impl, plus host-only export metadata (stripped on Solana SBF) |
| `#[blubber::record]` | Nested variable-width struct or `#[repr(u8)]` enum | `Bar`, `BarInit<'a>`, `BarRef<'a>`, `BarMut<'a>`, plus `as_<variant>_mut()` in-place variant editors for enums |
| `#[blubber::record(fixed)]` / `(fixed, padded)` | Fixed-width struct (concrete or generic) or fixed `#[repr(u8)]` enum (<= 128 B) packed with zero Rust padding | Implements `Fixed` and `Schema` directly on your type |
| `#[blubber::newtype]` | Distinct typed fixed wrapper (`repr = T`, optional `epoch`, `wire_name`, `no_key`) | Implements `Fixed` (plus `Key` / `FixedKey` unless `no_key` is set) with its own distinct account identity |

Field names and enum variant names are hashed into the account's discriminator (8-byte account type tag) by default. Add `#[blubber(wire_name = "old_name")]` to keep the same account byte format when renaming a Rust field or variant. See [define a schema](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#define-a-schema).

## Usage

Add [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#install) with its default `derive` feature — it re-exports `account`, `record` and `newtype` alongside the traits their expanded code requires.

If you invoke `blubber_derive` directly, keep `blubber` in `Cargo.toml` so macro expansion can resolve `blubber` items. See the [crate rustdoc](https://docs.rs/blubber-derive/0.6.0/blubber_derive/) and [`blubber::example_generated`](https://docs.rs/blubber/0.6.0/blubber/example_generated/index.html) for expanded output.
