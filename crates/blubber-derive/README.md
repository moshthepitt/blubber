# `blubber-derive`

Procedural macros for [Blubber](https://github.com/moshthepitt/blubber/blob/v0.5.0/README.md), a Rust library that edits growable lists, strings and maps inside Solana accounts (`&mut [u8]`) in place. Most programs get these macros through `blubber`'s default `derive` feature instead of depending on this crate directly.

## Choose a macro

A schema describes your fields and how Blubber encodes them. An account root covers the whole account, while a nested record covers an item or field. An initialiser holds the values for writing a new account and can borrow strings and slices from your caller.

- **`#[blubber::account]`** - generates initialisers (`<Name>Init`), split-borrow views (`<Name>View`), mutable editors (`<Name>Edit`, `<Name>FixedMut`, `<Name>VarEdit`), `Account`, `AccountSchema` and off-chain schema metadata (`const META`, stripped on Solana's on-chain SBF target) for concrete non-empty named structs.
- **`#[blubber::record]`** - generates nested schemas (`<Name>Init`, `<Name>Ref`, `<Name>Owned` under `alloc`) and `VarMutSchema`. Concrete non-empty named structs also get `<Name>Edit` and `<Name>FixedMut`. Generic structs and non-generic `#[repr(u8)]` tagged enums (unit, single- or multi-field tuple and struct variants) use `VarValueMut` through `VarMutSchema`.
- **`#[blubber::schema]`** (and `#[blubber::schema(account)]`) - the lower-level macro that emits `Schema`, `RootSchema` (for concrete types), `<Name>Init`, `<Name>Ref`, `<Name>Owned` (under `alloc`) and `VarMutSchema` (for generic structs and enums), without `<Name>View`/`<Name>Edit` session handles. Only `#[blubber::schema(account)]` emits `AccountSchema` and `const META: AccountMeta`.
- **`#[derive(Fixed)]`** - packs fields in declaration order with no Rust padding so a type can live in fixed-width arrays (`[T; N]`), lists or map values. It supports non-empty named non-generic `Copy` structs whose fields implement `Fixed` and `Schema`, and `#[repr(u8)]` `Copy` enums up to 128 bytes (all-unit, equal-width, or unequal-width with `#[blubber(padded)]`).

See the [guide](https://github.com/moshthepitt/blubber/blob/v0.5.0/docs/guide.md#define-a-schema) for field types and account identity.

## Depend on `blubber` or invoke the macros directly

Depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/v0.5.0/crates/blubber/README.md#install) with its default `derive` feature. It re-exports `account`, `record`, `schema` and `Fixed` alongside the traits their expanded code needs.

If you invoke `blubber_derive` directly, you still need `blubber` in `Cargo.toml`, because macro expansion resolves `blubber` as its companion crate. See the example in [crate rustdoc](https://docs.rs/blubber-derive/0.5.0/blubber_derive/#invoke-the-macros-directly).

## Find generated methods

See the generated item table on the [`schema` macro page](https://docs.rs/blubber-derive/0.5.0/blubber_derive/attr.schema.html#generated-account-api) and the rendered [`blubber::example_generated`](https://docs.rs/blubber/0.5.0/blubber/example_generated/index.html) module on docs.rs.
