# `blubber-derive`

Procedural macros for Blubber.

## Choose a macro

A schema describes your fields and how to encode them: an account root covers the whole account payload, while a nested schema covers an item or field. An initialiser is the input for writing a new value and can borrow strings and list items from the caller.

- **`#[blubber::schema]`** - an attribute macro for nonempty named structs and non-generic `#[repr(u8)]` tagged enums whose fields implement `Schema`. It generates the initialiser, reader and editor types. Pass `#[blubber::schema(account)]` on a concrete struct for an account root implementing `AccountSchema`, or omit `account` for a nested schema (nested structs may use generics; tagged enums are nested-only and support unit, single-field tuple and struct variants).
- **`#[derive(Fixed)]`** - a derive macro for nonempty named non-generic `Copy` structs whose fields implement `Fixed` and fixed-kind `Schema`, and for fixed `#[repr(u8)]` `Copy` enums up to 128<!-- num:schema.fixed_enum.max_bytes --> bytes (all-unit, equal-width payloads, or opt-in `#[blubber(padded)]` zero-padded unequal-width payloads). It packs fields in declaration order without native padding, so you can store the type as a fixed-width record or map value.

See the [guide](https://github.com/moshthepitt/blubber/blob/main/docs/guide.md#define-a-schema) for field types and account identity.

## Depend on `blubber` or invoke the macros directly

Depend on [`blubber`](https://github.com/moshthepitt/blubber/blob/main/crates/blubber/README.md#install) with its default `derive` feature, because it re-exports `schema` and `Fixed` alongside the traits their expanded code uses.

If you invoke `blubber_derive` directly, you must still depend on `blubber`, because macro expansion resolves `blubber` as its companion crate. See the example in the [crate rustdoc](https://docs.rs/blubber-derive/latest/blubber_derive/#invoke-the-macros-directly).

## Find generated methods

See the generated item table on the [`schema` macro page](https://docs.rs/blubber-derive/latest/blubber_derive/attr.schema.html#generated-account-api) and the rendered [`blubber::example_generated`](https://docs.rs/blubber/latest/blubber/example_generated/index.html) module on docs.rs.
