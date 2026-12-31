# `blubber-codegen`

Generate [`blubber-client`](https://www.npmjs.com/package/blubber-client) (`0.8.1`) TypeScript schemas (accounts and standalone records/enums), `@solana/kit` account helpers (`kitAccount` / `kitRegistry`), and Codama account and defined-type adapters straight from your Rust program without keeping two definitions in sync.

Every account's discriminator (8-byte account type tag), minimum length, fixed prefix, depth, and field graph come straight from `rustc` via `blubber::export_schema_json` (or `blubber::export_schema_json_with_types` to also export standalone instruction enums, structs, and newtypes; requires `alloc` on the host). `blubber-codegen` validates the JSON and writes matching TypeScript without duplicating layout maths.

## Install

```bash
cargo install blubber-codegen
```

## Workflow

1. Export `blubber-schema.json` from a host Rust test or `xtask` (`alloc` feature enabled):

```rust
let json = blubber::export_schema_json(&[Queue::EXPORT])?;
// Or include standalone instruction enums / records:
// let json = blubber::export_schema_json_with_types(&[Queue::EXPORT], &[QueueIx::WIRE_DESCRIPTOR])?;
std::fs::write("blubber-schema.json", json)?;
```

2. Generate TypeScript (plus optional `@solana/kit` or Codama adapters):

| Goal | Command |
| --- | --- |
| Generate `schema.ts` | `blubber-codegen --out-ts ts/schema.ts blubber-schema.json` |
| Generate `schema.ts` with `@solana/kit` helpers | `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json` |
| Pin a default `PROGRAM_ADDRESS` in `--kit` helpers | `blubber-codegen --kit --program-id <PUBKEY> --out-ts ts/schema.ts blubber-schema.json` |
| Emit a Codama adapter for accounts and standalone types | `blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js blubber-schema.json` |
| Catch Rust/TypeScript drift in CI | `blubber-codegen --check --kit --out-ts ts/schema.ts blubber-schema.json` |

## What you get

Running `blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json` emits checked schemas using `b.list`, `b.map` and `b.set`, TypeScript types, `@solana/kit` account helpers, and (for 2+ accounts) a multi-account registry. Standalone exported types emit `<Name>Schema`, `<Name>`, and `<Name>Input` (with `.encode`, `.decode`, `.tryDecode`, and `.codec`, ready to pass into `kitInstruction` from `blubber-client/kit`):

```ts
export const Queue = b.account('Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
}).assertContract({ discriminatorHex: '...', minAccountLen: 52, fixedPrefixLen: 32 });
export type QueueData = Infer<typeof Queue>;
export const createQueueKit = (programAddress: AddressLike) => kitAccount(Queue, programAddress);
// When a schema exports 2+ accounts, codegen also emits:
export const AccountsRegistry = b.registry([Queue, Vault]);
```

## CLI

```text
blubber-codegen [OPTIONS] <SCHEMA.json>

OPTIONS:
  --out-ts <FILE>                  Write TypeScript schema module (default: stdout if no --out-* is given)
  --out-json <FILE>                Write normalised schema JSON
  --out-codama <FILE>              Write Codama adapter module (accounts and standalone types)
  --codama-schema-import <SPEC>    Import specifier used by Codama adapter (default: ../schema.js)
  --kit                            Emit kitAccount / kitRegistry helpers in --out-ts
  --program-id <ADDRESS>           Export PROGRAM_ADDRESS and default it in --kit helpers
  --check                          Fail with non-zero status if any target file differs from generated output
  -h, --help                       Show this help
  -V, --version                    Show version
```
