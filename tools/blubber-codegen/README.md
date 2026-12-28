# blubber-codegen

Generate [`blubber-client`](https://www.npmjs.com/package/blubber-client) TypeScript schemas, concise `@solana/kit` helpers (`kitAccount` / `kitRegistry`), and Codama custom-account-data adapters from the `blubber-schema.json` file exported by your Rust program.

Every account's discriminator, minimum length, fixed-prefix length, depth, field names, and resolved type graph come straight from `rustc` via `blubber::export_schema_json` (requires the `alloc` feature on the host). `blubber-codegen` validates the JSON structure and emits matching TypeScript straight from those compiler-resolved values.

## Install

```bash
cargo install blubber-codegen
```

## Workflow

1. Enable `alloc` on `blubber` in a host test or `xtask` and export `blubber-schema.json`:

```rust
let json = blubber::export_schema_json(&[MyAccount::EXPORT])?;
std::fs::write("blubber-schema.json", json)?;
```

2. Generate TypeScript (and optional `@solana/kit` or Codama adapters):

| Goal | Command |
|---|---|
| Generate `schema.ts` | `blubber-codegen --out-ts ts/schema.ts blubber-schema.json` |
| Generate `schema.ts` with `@solana/kit` helpers (`kitAccount` / `kitRegistry`) | `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json` |
| Generate `schema.ts` with a default `PROGRAM_ADDRESS` | `blubber-codegen --kit --program-id <PUBKEY> --out-ts ts/schema.ts blubber-schema.json` |
| Emit a Codama custom-account-data adapter | `blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js blubber-schema.json` |
| Verify generated files are up to date in CI | `blubber-codegen --check --kit --out-ts ts/schema.ts blubber-schema.json` |

## CLI

```text
blubber-codegen [OPTIONS] <SCHEMA.json>

OPTIONS:
  --out-ts <FILE>                  Write TypeScript schema module (default: stdout if no --out-* is given)
  --out-json <FILE>                Write normalised canonical schema JSON
  --out-codama <FILE>              Write Codama custom-account-data adapter module
  --codama-schema-import <SPEC>    Import specifier used by Codama adapter (default: ../schema.js)
  --kit                            Emit concise kitAccount / kitRegistry helpers in --out-ts
  --program-id <ADDRESS>           Export PROGRAM_ADDRESS and default it in --kit helpers
  --check                          Fail with non-zero status if any target file differs from generated output
  -h, --help                       Show this help
  -V, --version                    Show version
```
