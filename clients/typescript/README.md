# `blubber-client`

Read and write [Blubber](https://github.com/moshthepitt/blubber/blob/main/README.md) Solana accounts in TypeScript, and fetch them with `@solana/kit`.

Blubber is a Rust library that stores growable lists, strings and maps inside one Solana account. This package decodes and encodes those bytes directly with no Node built-ins. It runs in Node 22.18+, browsers, edge runtimes and React Native, and rejects every byte pattern that `blubber-core` rejects with the same error code and byte offset. Its decoders and encoders also match `@solana/codecs-core`.

## Install

```bash
npm install blubber-client
# Optional, for RPC helpers in blubber-client/kit (@solana/kit 8 or 9):
npm install @solana/kit
# Optional, to generate schema.ts and Codama adapters straight from Rust:
cargo install blubber-codegen
```

## Quickstart

Generate `ts/schema.ts` straight from your Rust `#[blubber::schema]` program with [`blubber-codegen`](https://github.com/moshthepitt/blubber/blob/main/tools/blubber-codegen/README.md):

```bash
blubber-codegen --kit --out-ts ts/schema.ts src/
```

Or declare the matching schema by hand, as shown for the Rust `Queue` account from the [main README](https://github.com/moshthepitt/blubber/blob/main/README.md):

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

// Encode bigint, Uint8Array and Map fields safely for JSON.
const json = JSON.stringify(data, blubberJsonReplacer);
```

## Find the task

| Task | Use | Trap |
| --- | --- | --- |
| Generate `schema.ts` from Rust | `blubber-codegen --kit --out-ts ts/schema.ts src/` | Run `blubber-codegen --check` with the same flags (such as `--kit`) and `assert_ts_contract` in CI so Rust and TS never drift. |
| Check TS schema against Rust | `account.assertContract({ discriminatorHex, minAccountLen })` | First argument to `b.account` is `NAMESPACE` (default `'account:<StructName>'`), not an Anchor discriminator. |
| Decode raw bytes off-chain | `account.decode(bytes)` / `account.tryDecode(bytes)` | Checks bytes only; verify address, owner and `!executable` yourself, or use `blubber-client/kit`. |
| Fetch one or many accounts (Kit) | `fetchBlubberAccount`, `fetchMaybeBlubberAccount`, `fetchAllMaybeBlubberAccounts` | `fetchAllBlubberAccounts` still returns `MaybeBlubberAccount[]` in `0.3.x` and will throw on missing accounts in `0.4.0`. |
| Decode a Kit account synchronously | `decodeBlubberAccount`, `decodeBlubberFixedPrefix`, `decodeBlubberRegistryAccount` | Pass `programAddress`; rejects wrong owner and executable accounts. |
| Filter program accounts by fixed fields | `fetchProgramBlubberAccounts(..., { where })` or `account.memcmpFilters(where)` | Never use `dataSize`; spare bytes make valid accounts differ in size. |
| Fetch fixed headers without payloads | `fetchProgramBlubberFixedPrefixes` or `account.fixedPrefixDataSlice` | Includes all fixed-width fields (packed at the front regardless of declaration order). |
| Decode multiple account types | `b.registry([...])` and `fetchProgramBlubberRegistryAccounts` | Set `onUnknown: 'skip'` if the program also owns non-Blubber accounts. |
| Look up a key in a `Map<K, V>` | `mapSchema.get(entries, key)` or `{ as: 'map' }` on primitive keys | `b.bytes(N)` keys cannot use `{ as: 'map' }` because JS `Map` checks reference equality. |
| Encode nested `Option<Option<T>>` | `b.taggedOption(T)` with `some(v)` and `none()` | Nullable `b.option(T)` rejects `undefined` and cannot separate `None` from `Some(None)`. |
| Round-trip values through JSON | `toJsonValue` and `fromJsonValue` from `blubber-client/json` | `JSON.stringify` alone cannot distinguish numeric or hex `b.str()` fields from `bigint` or `Uint8Array`. |
| Bridge `@solana/web3.js` v1 | `account.memcmpFilters(where, { encoding: 'base58' })` | Convert `f.memcmp.offset` with `Number(...)` because Kit offsets are `bigint`. |

## Check your schema against Rust

Use [`blubber-codegen`](https://github.com/moshthepitt/blubber/blob/main/tools/blubber-codegen/README.md) to generate your schema. Every generated account ends with `.assertContract({ discriminatorHex, minAccountLen })`, and `blubber-codegen --check` plus `blubber_codegen::assert_ts_contract::<YourAccount>(include_str!("../ts/schema.ts"))` keep Rust and TypeScript locked together in CI.

If you write a schema by hand, call `assertContract({ discriminatorHex, minAccountLen })` right after `b.account(...)`. Pass the hex bytes of Rust's `YourAccount::DISCRIMINATOR` and the value of `YourAccount::MIN_ACCOUNT_LEN`.

`assertContract` runs when called and throws a diff if your TypeScript field order, types, namespace or semantic epoch drift from Rust. The first argument to `b.account(...)` must match `YourAccount::NAMESPACE`, which defaults to `'account:<StructName>'`. Passing an explicit `discriminator` override bypasses automatic layout hashing.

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
| `Map<K, V>` | `b.map(K, V)` or `b.map(K, V, { as: 'map' })` | `readonly (readonly [K, V])[]` or `ReadonlyMap<K, V>` |
| `Option<T>` | `b.option(T)` or `b.taggedOption(T)` | `T \| null` or `{ __option: 'Some'; value: T } \| { __option: 'None' }` |
| `FixedOption<T>` | `b.fixedOption(T)` | `T \| null` (or tagged with `{ tagged: true }`) |
| `#[blubber::schema]` struct | `b.struct({ ... })` | plain object |
| `#[derive(Fixed)]` struct | `b.fixedStruct({ ... })` | plain object |
| `#[blubber::schema]` enum | `b.enum([b.unit(...), b.tuple(...), b.variant(...)])` | `{ __kind, ... }` |
| `#[derive(Fixed)]` enum | `b.fixedEnum([...], { padded?: true })` | `{ __kind, ... }` (set `padded: true` for `#[blubber(padded)]`) |
| Custom `Codec` | `b.custom({ namespace, epoch }, wire)` | same as `wire` |

`b.map(K, V)` decodes to sorted `[K, V]` pairs by default. Look up keys in `O(log n)` time with `schema.get(entries, key)` and `schema.has(entries, key)` (or `mapGet` and `mapHas`). For `O(1)` lookup on primitive keys (`b.address()`, `b.bool()`, integers), pass `{ as: 'map' }` to decode a `ReadonlyMap<K, V>`, or call `mapToJsMap(entries)`. Raw `Uint8Array` keys (`b.bytes(N)`) are blocked from `{ as: 'map' }` at compile time because JavaScript `Map` checks reference equality. On encode, `b.map` accepts either `[K, V][]` or a `Map`.

Enum tags count up from `0` when omitted, or you can pass explicit tags (`b.unit('Idle')`, `b.tuple('Id', 10, b.u64())`, `b.variant('Pay', { to: b.address() })`).

Build and narrow tagged options with `some(v)`, `none()`, `isSome(opt)`, `isNone(opt)` and `unwrapOption(opt)`. Nullable options reject `undefined` on encode so a missing property fails instead of silently writing `None`.

## Fetch accounts with `@solana/kit`

Import RPC helpers from `blubber-client/kit`. They verify that the account is owned by `programAddress` and is not executable before decoding. Every helper accepts either a bare `Rpc` or a Kit / Gill client exposing `.rpc`, and either an `Address` or any signer or account object exposing `.address`.

```ts
import { createSolanaRpc, address } from '@solana/kit';
import {
  fetchBlubberAccount,
  fetchProgramBlubberAccounts,
  fetchProgramBlubberFixedPrefixes,
} from 'blubber-client/kit';
import { Queue } from './schema.js';

const rpc = createSolanaRpc('https://api.devnet.solana.com');
const programAddress = address('<YOUR_PROGRAM_ADDRESS>');
const queueAddress = address('<YOUR_QUEUE_ACCOUNT_ADDRESS>');

const account = await fetchBlubberAccount(rpc, queueAddress, Queue, {
  programAddress,
});
console.log(account.data.values.length, account.blubber.usedLen, account.blubber.spareLen);

// Equality filters on fixed prefix fields coalesce adjacent fields into one memcmp.
const byAuthority = await fetchProgramBlubberAccounts(rpc, programAddress, Queue, {
  where: { authority: account.data.authority },
});

// Fetch only the fixed prefix via RPC dataSlice, skipping variable payloads on the wire.
const headersOnly = await fetchProgramBlubberFixedPrefixes(rpc, programAddress, Queue);
```

For WebSockets, LiteSVM or custom transports, call `decodeBlubberAccount`, `decodeBlubberFixedPrefix` or `decodeBlubberRegistryAccount` directly on a Kit `EncodedAccount` or `MaybeEncodedAccount`.

For programs with several account types, build a registry with `b.registry([Queue, Config])` and fetch them via `fetchAllMaybeBlubberRegistryAccounts`, `fetchAllBlubberRegistryAccounts` or `fetchProgramBlubberRegistryAccounts` (set `onUnknown: 'skip'` to ignore accounts outside the registry).

## Filter accounts with `memcmp` and `dataSlice`

Blubber accounts grow and can keep spare bytes past `usedLen`, so the same logical data can sit in accounts of different sizes. Never filter Blubber accounts with a `dataSize` RPC filter, because it will miss accounts with spare bytes.

Filter by the 8-byte discriminator and any fixed-size fields at the start of the account with `memcmp`, `memcmpFilters` or `where`:

```ts
const allQueues = Queue.memcmp();
const byAuthority = Queue.memcmp('authority', authorityAddress);
const filters = Queue.memcmpFilters({ authority: authorityAddress });
const authorityOffset = Queue.fieldOffset('authority'); // 12
const slice = Queue.fixedPrefixDataSlice; // { offset: 0, length: Queue.fixedPrefixLen }
```

Variable-size fields cannot be passed to `memcmp()`, `memcmpFilters()` or `fieldOffset()` and fail both typechecking and runtime calls.

## Lossless JSON (`blubber-client/json`)

`JSON.stringify(..., blubberJsonReplacer)` works for logging, but `JSON.parse` cannot tell a numeric or hex `b.str()` field from a `bigint` or `Uint8Array`. For lossless round-trips in APIs or snapshots, import `blubber-client/json`:

```ts
import { toJsonValue, fromJsonValue, type InferJson } from 'blubber-client/json';
import { Queue } from './schema.js';

const wire: InferJson<typeof Queue> = toJsonValue(Queue, data);
const roundTripped = fromJsonValue(Queue, JSON.parse(JSON.stringify(wire)));
```

`toJsonValue` and `fromJsonValue` map `bigint` to decimal strings, `Uint8Array` to lowercase hex, `ReadonlyMap` to `[k, v][]` pairs and non-finite floats to `'NaN' | 'Infinity' | '-Infinity'`. String fields stay untouched.

## Use with Codama

Codama cannot model Blubber's variable layout natively, so point the generated account type at a custom module that delegates to `Queue.decoder`, `Queue.encoder` and `Queue.codec`. You can generate that module automatically with `blubber-codegen`:

```bash
blubber-codegen --out-ts ts/schema.ts --out-codama ts/codama-accounts.ts --codama-schema-import ./schema.js src/
```

Or wire it by hand:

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
export const getQueueDataCodec = () => Queue.codec;
```

Codama's generated `decode*` helpers decode raw bytes only and do not verify account owner or `!executable`. Check both yourself, or fetch through `blubber-client/kit`.

## Use with `@solana/web3.js` v1

If your app still runs on `@solana/web3.js` v1, bridge directly with no extra packages. Convert `memcmp` `bigint` offsets with `Number(...)` because v1 `Connection.getProgramAccounts` expects `number` offsets:

```ts
import type { Connection, PublicKey } from '@solana/web3.js';
import { BlubberError, type AccountSchema, type FieldMap, type FixedFieldsIn } from 'blubber-client';

export async function fetchV1Accounts<N extends string, F extends FieldMap>(
  connection: Connection,
  programId: PublicKey,
  schema: AccountSchema<N, F>,
  where?: Partial<FixedFieldsIn<F>>,
) {
  const filters = schema.memcmpFilters(where, { encoding: 'base58' }).map((f) => ({
    memcmp: { offset: Number(f.memcmp.offset), bytes: String(f.memcmp.bytes) },
  }));
  const rows = await connection.getProgramAccounts(programId, { filters });
  return rows.map(({ pubkey, account }) => {
    if (!account.owner.equals(programId) || account.executable) throw new BlubberError('WrongOwner');
    return { pubkey, data: schema.decode(account.data) };
  });
}
```

## Handle errors

`BlubberErrorCode` mirrors `blubber_core::ErrorKind` from `0xB101` through `0xB121`. Every `BlubberError` carries `kind`, `code`, `offset`, `path` and optional `detail`. Format `err.path` into a field path string with `formatPath(err.path)`, map an on-chain `ProgramError::Custom(code)` back to its name with `errorKindFromCustomCode(code)`, and narrow caught errors with `isBlubberError(err, 'InvalidPadding')`.

## Rules before you ship

- Match Rust field order, `NAMESPACE` and `SEMANTIC_EPOCH`, and lock it with `assertContract`.
- Use `bigint` for `u64`, `u128`, `i64` and `i128`; use `blubber-client/json` when round-tripping through `JSON.parse`.
- Decoded maps default to sorted `[K, V]` arrays (`schema.get` / `mapGet`); opt into `{ as: 'map' }` only on primitive keys.
- Pass `null` (never `undefined`) for nullable `b.option(T)`, and use `b.taggedOption(T)` for nested `Option<Option<T>>`.
- Verify account address, owner and `!executable` yourself when calling `decode`, or use `blubber-client/kit`.
- Never filter Blubber accounts with `dataSize`; use `memcmp`, `memcmpFilters` or `where`.

## Examples

See [`blubber-examples`](https://github.com/moshthepitt/blubber-examples) for three Pinocchio + Blubber programs whose TypeScript account schemas and `@solana/kit` helpers are generated with `blubber-codegen` and tested end-to-end against LiteSVM.

## Licence

Apache-2.0. See [`LICENSE`](https://github.com/moshthepitt/blubber/blob/main/LICENSE).
