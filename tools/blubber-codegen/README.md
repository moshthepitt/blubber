# blubber-codegen

Generate [`blubber-client`](https://www.npmjs.com/package/blubber-client) TypeScript schemas, typed `@solana/kit` helpers and Codama custom-account-data adapters from `blubber-schema.json` exported by your Rust program.

Every account's discriminator, minimum length, fixed-prefix length, depth and resolved field and enum graph come straight from `rustc` via [`blubber::meta::export_schema_json`](https://docs.rs/blubber/0.5.0/blubber/meta/index.html) (requires the `alloc` feature on the host). Type aliases, `use` imports, `cfg` flags and macros resolve inside the Rust compiler instead of a separate source parser. See [`SPEC.md#layout-bound-identity`](https://github.com/moshthepitt/blubber/blob/v0.5.0/SPEC.md#layout-bound-identity) for how account discriminators are computed.

## Install

```bash
cargo install blubber-codegen
```

## Workflow

1. Enable `alloc` on `blubber` in a host test or `xtask` and export `blubber-schema.json`:

```rust
let json = blubber::meta::export_schema_json(&[MyAccount::META])?;
std::fs::write("blubber-schema.json", json)?;
```

2. Generate TypeScript (and optional `@solana/kit` or Codama wrappers):

| Goal | Command |
|---|---|
| Generate `schema.ts` | `blubber-codegen --out-ts ts/schema.ts blubber-schema.json` |
| Generate `schema.ts` with `@solana/kit` helpers (`decode<Name>`, `fetch<Name>`, fixed-prefix and registry wrappers) | `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json` |
| Emit a Codama custom-account-data adapter | `blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js blubber-schema.json` |
| Verify generated files are up to date in CI | `blubber-codegen --check --kit --out-ts ts/schema.ts blubber-schema.json` |

## CLI

```text
blubber-codegen [OPTIONS] <SCHEMA.json>

OPTIONS:
  --out-ts <FILE>                  Write TypeScript schema module (default: stdout if no --out-* is given)
  --out-json <FILE>                Write normalised canonical blubber-schema.json
  --out-codama <FILE>              Write Codama custom-account-data adapter module
  --codama-schema-import <SPEC>    Import specifier used by Codama adapter (default: ../schema.js)
  --kit                            Emit typed @solana/kit wrapper helpers in --out-ts
  --check                          Fail with non-zero status if any target file differs from generated output
  -h, --help                       Show this help
  -V, --version                    Show version
```

When reading `schema.json`, `blubber-codegen` re-checks every account's `discriminator_hex`, `min_account_len`, `fixed_prefix_len`, `depth`, nested type definitions and cycle rules, and emits `.assertContract({ discriminatorHex, minAccountLen })` on every generated TypeScript account.
