# `blubber-derive`

Procedural macros for [Blubber](https://github.com/moshthepitt/blubber/blob/main/README.md), a Rust library that edits growable lists, strings and maps inside Solana accounts in place. Most programs get these macros through `blubber`'s default `derive` feature instead of depending on this crate directly.

## Choose a macro

A schema describes your fields and how Blubber encodes them. An account root covers the whole account, while a nested schema covers an item or field. An initialiser holds the values for writing a new account and can borrow strings and slices from your caller.

- **`#[blubber::schema]`** generates initialisers, readers and editors for nonempty named structs and non-generic `#[repr(u8)]` tagged enums whose fields implement `Schema`. Pass `#[blubber::schema(account)]` on a concrete struct to make an account root (`AccountSchema`). Omit `account` for a nested schema. Nested structs may use generics; tagged enums are nested-only and support unit, single-field tuple and struct variants.
- **`#[derive(Fixed)]`** packs fields in declaration order with no Rust padding so a type can live in fixed-width lists or map values. It supports nonempty named non-generic `Copy` structs whose fields implement `Fixed`. It also supports `#[repr(u8)]` `Copy` enums up to 128<!-- num:schema.fixed_enum.max_bytes --> bytes: all-unit enums, equal-width variants, or unequal-width variants marked `#[blubber(padded)]` to zero-pad shorter variants.

See the [guide](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#define-a-schema) for field types and account identity.

## Depend on `blubber` or invoke the macros directly

Depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#install) with its default `derive` feature. It re-exports `schema` and `Fixed` alongside the traits their expanded code needs.

If you invoke `blubber_derive` directly, you still need `blubber` in `Cargo.toml`, because macro expansion resolves `blubber` as its companion crate. See the example in [crate rustdoc](https://docs.rs/blubber-derive/latest/blubber_derive/#invoke-the-macros-directly).

## Find generated methods

See the generated item table on the [`schema` macro page](https://docs.rs/blubber-derive/latest/blubber_derive/attr.schema.html#generated-account-api) and the rendered [`blubber::example_generated`](https://docs.rs/blubber/latest/blubber/example_generated/index.html) module on docs.rs.
