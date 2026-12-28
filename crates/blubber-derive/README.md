# `blubber-derive`

Procedural macros for [Blubber](https://github.com/moshthepitt/blubber/blob/v0.6.0/README.md), a Rust library that edits growable lists, strings, maps and sets inside Solana accounts (`&mut [u8]`) in place. Most programs get these macros through `blubber`'s default `derive` feature instead of depending on this crate directly.

## Choose a macro

A schema describes your fields and how Blubber encodes them. An account root covers the whole account, while a nested record covers a field or collection item.

- **`#[blubber::account]`** - Defines a top-level account (optional `namespace = "..."`, `semantic_epoch = N`, `discriminator = [...]`). Generates 4 types (`Foo`, `FooInit<'a>`, `FooRef<'a>`, `FooMut<'a>`), implements `Schema` and `Account`, and emits off-chain `const EXPORT: AccountExport` (stripped on Solana SBF).
- **`#[blubber::record]`** - Defines a nested variable struct or `#[repr(u8)]` tagged enum. Generates 4 types (`Bar`, `BarInit<'a>`, `BarRef<'a>`, `BarMut<'a>`), plus typed `as_<variant>_mut()` in-place variant editors for enums.
- **`#[blubber::record(fixed)]` / `#[blubber::record(fixed, padded)]`** - Packs a fixed-width struct (concrete or generic) or fixed `#[repr(u8)]` enum (up to 128 bytes) with zero Rust padding. Emits 1 type (`Baz` itself implementing `Fixed` and `Schema`, plus `PodFixed` automatically when every field accepts all bit patterns).
- **`#[blubber::newtype]`** - Defines a domain-separated fixed/key wrapper (`#[blubber::newtype(repr = T, epoch = N, wire_name = "...", no_key)]`) with distinct account identity (Tag 10). Emits 1 type implementing `Fixed` (and `PodFixed` / `Key` / `FixedKey` when its inner type does).

Struct field names and enum variant names are hashed into account identity by default; add `#[blubber(wire_name = "old_name")]` to keep wire identity across pure Rust renames. See the [guide](https://github.com/moshthepitt/blubber/blob/v0.6.0/docs/guide.md#define-a-schema).

## Depend on `blubber` or invoke the macros directly

Depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/v0.6.0/crates/blubber/README.md#install) with its default `derive` feature. It re-exports `account`, `record` and `newtype` alongside the traits their expanded code needs.

If you invoke `blubber_derive` directly, you still need `blubber` in `Cargo.toml`, because macro expansion resolves `blubber` as its companion crate. See the example in [crate rustdoc](https://docs.rs/blubber-derive/0.6.0/blubber_derive/) and the rendered [`blubber::example_generated`](https://docs.rs/blubber/0.6.0/blubber/example_generated/index.html) module on docs.rs.
