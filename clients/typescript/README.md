# `blubber-client`

Read and write [Blubber](../../README.md) Solana accounts in TypeScript, and fetch them with `@solana/kit`.

Blubber is a Rust library that stores growable lists, strings and maps inside one Solana account. This package decodes and encodes those bytes directly, with no Node built-ins. It runs in Node 22.18+, browsers, edge runtimes and React Native, and rejects every byte pattern that `blubber-core` rejects with the same error code and byte offset. Its decoders and encoders also match `@solana/codecs-core`.

## Install

```bash
npm install blubber-client
# Optional, for RPC helpers in blubber-client/kit (@solana/kit 8 or 9):
npm install @solana/kit
```

## Quickstart

Match the Rust `Queue` account from the [main README](../../README.md):

```ts
import { b, blubberJsonReplacer, type Infer } from 'blubber-client';

export const Queue = b.account('account:Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
}).assertContract({
  discriminatorHex: 'cbb2afe96ff51a18', // Queue::DISCRIMINATOR in hex
  minAccountLen: 48, // Queue::MIN_ACCOUNT_LEN
});

export type QueueData = Infer<typeof Queue>;

// Decode raw account bytes; spare bytes past usedLen are ignored.
const data = Queue.decode(rawAccountBytes);

// Encode canonical bytes, optionally reserving spare storage capacity.
const bytes = Queue.encode(data, { storageLen: 256 });

// Encode bigint and Uint8Array fields safely for JSON.
const json = JSON.stringify(data, blubberJsonReplacer);
```

## Check your schema against Rust

Call `assertContract({ discriminatorHex, minAccountLen })` right after `b.account(...)`. Pass the hex bytes of Rust's `YourAccount::DISCRIMINATOR` and the value of `YourAccount::MIN_ACCOUNT_LEN`.

`assertContract` runs when called and throws immediately if your TypeScript field order, types, namespace or semantic epoch drift from Rust. The first argument to `b.account(...)` must match `YourAccount::NAMESPACE`, which defaults to `'account:<StructName>'`. That string is Blubber's own schema namespace, not an Anchor discriminator. If you pass an explicit `discriminator` override, it bypasses automatic layout hashing.

## Supported types

| Rust type | `blubber-client` builder | JavaScript value |
| --- | --- | --- |
| `u8`, `u16`, `u32`, `i8`, `i16`, `i32` | `b.u8()` .. `b.i32()` | `number` |
| `u64`, `u128`, `i64`, `i128` | `b.u64()` .. `b.i128()` | `bigint` |
| `bool` | `b.bool()` | `boolean` |
| `f32`, `f64` | `b.f32()`, `b.f64()` | `number` |
| `Address`, `[u8; N]` | `b.address()`, `b.bytes(N)` | base58 `string`, `Uint8Array` |
| `Str` | `b.str()` | `string` |
| `List<T>` | `b.list(T)` | `readonly T[]` |
| `List<u8>` | `b.byteList()` | `Uint8Array` |
| `Map<K, V>` | `b.map(K, V)` | `readonly (readonly [K, V])[]` (sorted) |
| `Option<T>` | `b.option(T)` or `b.taggedOption(T)` | `T \| null` or `{ some: true; value: T } \| { some: false }` |
| `FixedOption<T>` | `b.fixedOption(T)` | `T \| null` (or tagged with `{ tagged: true }`) |
| `#[blubber::schema]` struct | `b.struct({ ... })` | plain object |
| `#[derive(Fixed)]` struct | `b.fixedStruct({ ... })` | plain object |
| `#[blubber::schema]` enum | `b.enum({ ... })` | `{ __kind, ... }` |
| `#[derive(Fixed)]` enum | `b.fixedEnum({ ... })` | `{ __kind, ... }` (set `padded: true` for `#[blubber(padded)]`) |

Look up keys in a decoded `Map<K, V>` in `O(log n)` time with `mapGet(entries, key, keyCodec)`. When encoding, `b.map` accepts either an array of `[K, V]` pairs or a JavaScript `Map`.

## Fetch accounts with `@solana/kit`

Import RPC helpers from `blubber-client/kit`. They check that the account is owned by `programAddress` and is not executable before decoding:

```ts
import { createSolanaRpc, address } from '@solana/kit';
import {
  fetchBlubberAccount,
  fetchProgramBlubberAccounts,
} from 'blubber-client/kit';
import { Queue } from './schema.js';

const rpc = createSolanaRpc('https://api.devnet.solana.com');
const programAddress = address('<YOUR_PROGRAM_ADDRESS>');
const queueAddress = address('<YOUR_QUEUE_ACCOUNT_ADDRESS>');

const account = await fetchBlubberAccount(rpc, queueAddress, Queue, {
  programAddress,
});
console.log(account.data.values.length, account.blubber.usedLen, account.blubber.spareLen);

const byAuthority = await fetchProgramBlubberAccounts(rpc, programAddress, Queue, {
  filters: [Queue.memcmp('authority', account.data.authority)],
});
```

`fetchMaybeBlubberAccount` and `fetchAllBlubberAccounts` are exported from `blubber-client/kit` with the same owner and executable checks.

## Filter accounts with `memcmp`

Blubber accounts grow and can keep spare bytes past `usedLen`, so the same logical data can sit in accounts of different sizes. Never filter Blubber accounts with a `dataSize` RPC filter, because it will miss accounts with spare bytes.

Filter by the 8-byte discriminator and any fixed-size fields at the start of the account with `memcmp`:

```ts
const allQueues = Queue.memcmp();
const byAuthority = Queue.memcmp('authority', authorityAddress);
const authorityOffset = Queue.fieldOffset('authority'); // 12
```

Variable-size fields cannot be passed to `memcmp()` or `fieldOffset()` and fail both typechecking and runtime calls.

## Use with Codama

Codama cannot model Blubber's variable layout natively, so point the generated account type at a small hooked module that delegates to `Queue.decoder` and `Queue.encoder`:

```js
// codama.mjs
import { renderVisitor } from '@codama/renderers-js';

codama.accept(
  renderVisitor('.', {
    linkOverrides: { definedTypes: { queueData: 'hooked' } },
  }),
);
```

```ts
// src/hooked/index.ts
import { Queue, type QueueData } from '../schema.js';
import type { InferInput } from 'blubber-client';

export type { QueueData };
export type QueueDataArgs = InferInput<typeof Queue>;
export const getQueueDataDecoder = () => Queue.decoder;
export const getQueueDataEncoder = () => Queue.encoder;
```

## Handle errors

`BlubberErrorCode` mirrors `blubber_core::ErrorKind` from `0xB101` through `0xB121`. Call `errorKindFromCustomCode(code)` to turn an on-chain `ProgramError::Custom(code)` into its symbolic name, and `isBlubberError(err, 'InvalidPadding')` to narrow a caught error.

## Rules before you ship

- Match Rust field order, `NAMESPACE` and `SEMANTIC_EPOCH`, and lock it with `assertContract`.
- Pass and read `bigint` for `u64`, `u128`, `i64` and `i128`, and use `blubberJsonReplacer` with `JSON.stringify`.
- Decoded maps are sorted `[K, V]` arrays, not JS `Map` instances; look keys up with `mapGet`.
- Use `b.taggedOption(T)` for nested `Option<Option<T>>`, because `null` cannot distinguish `None` from `Some(None)`.
- `Queue.decode(bytes)` checks bytes only; verify account address, owner and `!executable` yourself, or use `blubber-client/kit`.
- Never filter Blubber accounts with `dataSize`; always use `memcmp`.

## Licence

Apache-2.0. See [`LICENSE`](../../LICENSE).
