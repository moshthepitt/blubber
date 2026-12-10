# blubber-codegen

Generate `blubber-client` TypeScript schemas, `blubber-schema.json`, and Codama account-codec adapters directly from Rust `#[blubber::schema]` and `#[derive(blubber::Fixed)]` definitions.

Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`. Pair that with `blubber_codegen::assert_ts_contract::<MyAccount>(...)` in your Rust tests so any drift between `rustc` and TypeScript fails CI immediately.

## Find the task

| Goal | Command or API |
| --- | --- |
| Generate `schema.ts` from a program crate | `blubber-codegen --out-ts ts/schema.ts programs/blubber-demo/src` |
| Generate `schema.ts` with `@solana/kit` fetch and decode helpers | `blubber-codegen --kit --out-ts ts/schema.ts programs/blubber-demo/src` |
| Emit `blubber-schema.json` alongside TypeScript | `blubber-codegen --out-ts ts/schema.ts --out-json blubber-schema.json src/` |
| Emit a Codama custom-account-data adapter | `blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js src/` |
| Check generated files are up to date in CI | `blubber-codegen --check --out-ts ts/schema.ts src/` |
| Anchor generated TypeScript to `rustc` in `cargo test` | `blubber_codegen::assert_ts_contract::<MyAccount>(include_str!("../ts/schema.ts"))` |

## CLI

```text
blubber-codegen [OPTIONS] <INPUT.rs|DIR>...

  --out-ts <FILE>                Write TypeScript schema module (stdout if no --out-* is passed)
  --out-json <FILE>              Write canonical blubber-schema.json IR (version 1)
  --out-codama <FILE>            Write Codama custom-account-data adapter module
  --codama-schema-import <SPEC>  Import specifier used by the Codama adapter (default: ../schema.js)
  --kit                          Emit typed @solana/kit decode and fetch wrappers via blubber-client/kit
  --check                        Exit non-zero if any target file differs from generated output
  -h, --help                     Show usage
  -V, --version                  Show version
```

Directories are walked recursively in sorted order, skipping `target`, `.git`, and `node_modules`. Items inside `#[cfg(test)]` modules are ignored so test fixtures do not leak into client output.

## Anchor generated output to `rustc`

Because `blubber-codegen` reads Rust source files with `syn`, add one assertion per on-chain account to your program's test suite:

```rust
#[test]
fn generated_ts_matches_rustc() {
    let ts = include_str!("../ts/schema.ts");
    blubber_codegen::assert_ts_contract::<MyAccount>(ts).unwrap();
}
```

`assert_ts_contract` checks the generated `discriminatorHex` and `minAccountLen` against `A::DISCRIMINATOR` and `A::MIN_ACCOUNT_LEN` produced by `blubber-derive`.

## Supported Rust syntax

- `#[blubber::schema(account, namespace = "...", semantic_epoch = N, discriminator = [...])]`
- `#[blubber::schema]` and `#[derive(blubber::Fixed)]` structs with named fields
- `#[repr(u8)]` enums with explicit `u8` tags (unit, single-field tuple, and named-field variants), including `#[blubber(padded)]` on fixed enums
- Primitives (`u8`..`u128`, `i8`..`i128`, `bool`, `f32`, `f64`), `Address`, `[u8; N]`, `Str`, `List<u8>` (emitted as `b.byteList()`), `List<T>`, `Map<K, V>`, `Option<T>`, `FixedOption<T>`, and local non-generic `type Alias = ...;`
- Nested `Option<Option<T>>`, `Option<FixedOption<T>>`, and `FixedOption<FixedOption<T>>` (automatically emitted as `b.taggedOption(...)` / `b.fixedOption(..., { tagged: true })`)
- `///` doc comments preserved as JSDoc
- Multi-account `AccountsRegistry = b.registry([...])` when two or more accounts are present

## Rejected cleanly (fail-loud)

Rather than guessing wire layouts, `blubber-codegen` rejects constructs that require compiler type resolution or violate Blubber schema rules:

- Cross-crate or unresolved schema types
- Generic structs, enums, or const-generic array lengths (`[u8; N]`)
- `#[cfg(...)]` conditional fields
- Custom `MapKey` newtypes outside the built-in key types (integers, `bool`, `Address`, `[u8; N]`)
- All-zero discriminators, missing `#[repr(u8)]`, implicit enum tags, duplicate tags, cyclic schemas, and nesting depth above 16
