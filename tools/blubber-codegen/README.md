# blubber-codegen

Generate [`blubber-client`](https://github.com/moshthepitt/blubber/blob/main/clients/typescript/README.md) TypeScript schemas, `blubber-schema.json` and Codama account-codec adapters directly from Rust `#[blubber::schema]` and `#[derive(blubber::Fixed)]` definitions.

Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`. Pair that with `blubber_codegen::assert_ts_contract::<MyAccount>(...)` in your Rust tests so any drift between `rustc` and TypeScript fails CI immediately.

## Install

Requires Rust 1.89.0 or newer. Generated TypeScript targets `blubber-client` `0.4.1` (and optional `@solana/kit` 8 or 9 when using `--kit`).

```bash
# Install the CLI binary:
cargo install blubber-codegen
# Add as a dev-dependency for assert_ts_contract in cargo test:
cargo add --dev blubber-codegen@0.4.1
```

## Find the task

| Goal | Command or API |
| --- | --- |
| Generate `schema.ts` from a program crate | `blubber-codegen --out-ts ts/schema.ts src/` |
| Generate `schema.ts` with `@solana/kit` fetch and decode helpers (`decode<Name>`, `fetch<Name>`, fixed-prefix and registry wrappers) | `blubber-codegen --kit --out-ts ts/schema.ts src/` |
| Emit `blubber-schema.json` alongside TypeScript | `blubber-codegen --out-ts ts/schema.ts --out-json blubber-schema.json src/` |
| Emit a Codama custom-account-data adapter | `blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js src/` |
| Check generated files are up to date in CI | `blubber-codegen --check --out-ts ts/schema.ts src/` |
| Check generated TypeScript against `rustc` in `cargo test` | `blubber_codegen::assert_ts_contract::<MyAccount>(include_str!("../ts/schema.ts"))` |

Pass the same generation flags (such as `--kit`) to `--check` that you used to write the file, or `--check` will report a diff.

## CLI

```text
blubber-codegen [OPTIONS] <INPUT.rs|DIR>...

  --out-ts <FILE>                Write TypeScript schema module (stdout if no --out-* is passed)
  --out-json <FILE>              Write canonical blubber-schema.json schema description (version 1)
  --out-codama <FILE>            Write Codama custom-account-data adapter module
  --codama-schema-import <SPEC>  Import specifier used by the Codama adapter (default: ../schema.js)
  --kit                          Emit typed @solana/kit decode and fetch wrappers via blubber-client/kit
  --check                        Exit non-zero if any target file differs from generated output
  -h, --help                     Show usage
  -V, --version                  Show version
```

With `--kit`, each account emits `decode<Name>`, `decode<Name>FixedPrefix`, `fetch<Name>`, `fetchMaybe<Name>`, `fetchAllMaybe<Name>s`, `fetchAll<Name>FixedPrefixes`, `fetchProgram<Name>s` and `fetchProgram<Name>FixedPrefixes`. When two or more accounts exist, `--kit` also emits `AccountsRegistry` helpers (`decodeAccountsRegistry`, `fetchAllMaybeAccountsRegistry`, `fetchAllAccountsRegistry` and `fetchProgramAccountsRegistry`).

Directories are walked recursively in sorted order, skipping `target`, `.git` and `node_modules`. Files with `#![cfg(test)]` and items guarded by test-only `#[cfg(...)]` attributes (such as `#[cfg(test)]`, `#[cfg(all(test, ...))]`, or `#[cfg(any(...))]` when every branch requires `test`) are skipped so test fixtures do not leak into client output.

## Check generated output against `rustc`

Because `blubber-codegen` parses Rust source files without running `rustc`, add one assertion per on-chain account to your program's test suite:

```rust
#[test]
fn generated_ts_matches_rustc() {
    let ts = include_str!("../ts/schema.ts");
    blubber_codegen::assert_ts_contract::<MyAccount>(ts).unwrap();
}
```

`assert_ts_contract` checks the generated `discriminatorHex` and `minAccountLen` against `A::DISCRIMINATOR` and `A::MIN_ACCOUNT_LEN` produced by `blubber-derive`, and supports multiple accounts sharing a `namespace` with different `semantic_epoch` values.

## Supported Rust syntax

- `#[blubber::schema(account, namespace = "...", semantic_epoch = N, discriminator = [...])]`
- `#[blubber::schema]` and `#[derive(blubber::Fixed)]` structs with named fields, including raw identifiers (`r#...`)
- `#[repr(u8)]` enums with explicit `u8` tags (unit, single-field tuple and named-field variants), including `#[blubber(padded)]` on fixed enums
- Primitives (`u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`), `Address`, fixed byte arrays with positive literal lengths (`[u8; N]` with `N > 0`, such as `[u8; 32]`), `Str`, `List<u8>` (emitted as `b.byteList()`), `List<T>`, `Map<K, V>`, `Option<T>`, `FixedOption<T>` and local non-generic `type Alias = ...;`
- Nested `Option<Option<T>>`, `Option<FixedOption<T>>` and `FixedOption<FixedOption<T>>` (automatically emitted as `b.taggedOption(...)` and `b.fixedOption(..., { tagged: true })`)
- Accounts with nesting depth `9..=16` (automatically emitted with `maxDepth` so generated TypeScript matches `max-depth-16`)
- `///` doc comments preserved as JSDoc
- Multi-account `AccountsRegistry = b.registry([...])` when two or more accounts are present

## Rejected constructs

`blubber-codegen` does not guess wire layouts. It rejects constructs that require compiler type resolution, collide in generated TypeScript or break Blubber schema rules:

- Cross-crate or unresolved schema types
- Type aliases that shadow built-in or Blubber schema types, and conflicting duplicate aliases referenced by a schema
- Name collisions between Blubber types and accounts, emitted TypeScript identifier collisions, JavaScript and TypeScript strict-mode reserved keywords as type or account names, and `'__proto__'` field names
- Generic structs, enums or const-generic array lengths (`[u8; N]` where `N` is not an integer literal)
- `#[cfg(...)]` conditional struct fields, enum variants, or named and tuple enum variant fields
- Custom `MapKey` newtypes outside the built-in key types (integers, `bool`, `Address`, fixed-length `[u8; N]`)
- Zero-length byte arrays (`[u8; 0]`), empty structs and fixed enums wider than 128 bytes
- All-zero discriminators, missing `#[repr(u8)]`, implicit enum tags, duplicate tags, cyclic schemas and nesting depth above 16

## Where to go next

- [Blubber main README](https://github.com/moshthepitt/blubber/blob/main/README.md)
- [`blubber-client` TypeScript guide](https://github.com/moshthepitt/blubber/blob/main/clients/typescript/README.md)
- [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) for example Pinocchio + Blubber programs using `blubber-codegen` (Kit helpers and `--check` drift verification via `xtask`) and `assert_ts_contract` in CI

## Licence

Apache-2.0. See [`LICENSE`](https://github.com/moshthepitt/blubber/blob/main/LICENSE).
