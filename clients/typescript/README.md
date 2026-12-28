# `blubber-client`

Read and write [Blubber](https://github.com/moshthepitt/blubber) Solana accounts in TypeScript, and fetch them fail-closed with `@solana/kit`.

Blubber stores growable strings, `ChunkedList`s, `PagedMap` B+trees, sets, enums, and nested records inside one Solana account with a 16-byte account header (format version, closed tombstone, re-entrancy lock flag, and edit counter). This package bundles the decoder, encoder, lazy view engine, SHA-256 account identity, and schema builders into one portable ESM entrypoint (`dist/index.js`, under 12 KiB gzipped; zero `node:*` built-ins or `Buffer` references), with optional subpaths `blubber-client/kit` and `blubber-client/json` (each under 2 KiB gzipped).

## Install

```bash
npm install blubber-client
# Optional, for fail-closed RPC helpers in blubber-client/kit (@solana/kit 8 or 9):
npm install @solana/kit
# Optional, to generate schema.ts and Codama adapters straight from Rust:
cargo install blubber-codegen
```

## Quickstart

Export `schema.json` from Rust (`blubber::export_schema_json`, requires `alloc` on the host) and generate `ts/schema.ts` with `blubber-codegen`:

```bash
blubber-codegen --kit --out-ts ts/schema.ts schema.json
```

Or declare the matching schema by hand:

```ts
import { b, encodeAccountInto, viewAccount, viewAccountUnchecked, type Infer } from 'blubber-client';

export const Queue = b.account('Queue', {
  authority: b.address(),
  values: b.flatList(b.u64()),
  notes: b.chunkedList(b.str(), 32),
  book: b.pagedMap(b.str(), b.u64(), 2048),
}).assertContract({
  discriminatorHex: '<Queue::DISCRIMINATOR hex>',
  minAccountLen: 68, // 16-byte account header + MIN_SIZE (32 fixed + 8 var dir + 12 empty collections)
  fixedPrefixLen: 32, // packed fixed payload width (excludes 16-byte header)
});

export type QueueData = Infer<typeof Queue>;

// Decode raw account bytes; spare bytes past usedLen are ignored.
const data = Queue.decode(rawAccountBytes);

// Encode canonical account bytes, optionally reserving spare capacity or setting editGen.
const bytes = Queue.encode(data, { storageLen: 512, editGen: 1 });

// Atomic encode into an existing buffer (validates capacity & payload before writing byte 0).
const end = encodeAccountInto(Queue, data, targetBuffer, 0);

// Checked-by-default view (snapshots bytes + validates full account) or O(1) unchecked view.
const checked = viewAccount(Queue, bytes);
const lazy = viewAccountUnchecked(Queue, bytes);
const first = lazy.get('values').get(0);
lazy.validate();
```

## Supported types

| Rust type | `blubber-client` builder | JavaScript value |
| --- | --- | --- |
| `u8`..`u32`, `i8`..`i32` | `b.u8()`..`b.i32()` | `number` |
| `u64`, `u128`, `i64`, `i128` | `b.u64()`..`b.i128()` | `bigint` |
| `bool`, `f32`, `f64` | `b.bool()`, `b.f32()`, `b.f64()` | `boolean`, `number` (canonical NaN) |
| `Address` | `b.address()` | base58 `Address` string |
| `[T; N]` (`N >= 1`) | `b.array(T, N)` | `readonly T[]` (accepts `Uint8Array` for `[u8; N]`) |
| `#[blubber::newtype(repr = T)]` | `b.newtype(wireName, T, epoch?)` | same as `T` (domain-separated identity) |
| `Str` | `b.str()` | `string` (native `fatal: true` UTF-8) |
| `Option<T>`, `FixedOption<T>` | `b.option(T)`, `b.taggedOption(T)`, `b.fixedOption(T)` | `T \| null` or `TaggedOption<T>` |
| `FlatList<T>`, `ChunkedList<T, B>` | `b.flatList(T)` (`b.list`), `b.chunkedList(T, B = 32)` | `readonly T[]` |
| `FlatMap<K, V>`, `PagedMap<K, V, P>` | `b.flatMap(K, V)`, `b.pagedMap(K, V, P = 2048)` (`b.map`) | `readonly [K, V][]` or `ReadonlyMap<K, V>` (`{ as: 'map' }`) |
| `FlatSet<K>`, `PagedSet<K, P>` | `b.flatSet(K)`, `b.pagedSet(K, P = 2048)` (`b.set`) | `readonly K[]` or `ReadonlySet<K>` (`{ as: 'set' }`) |
| `#[blubber::record]` / `#[blubber::record(fixed)]` | `b.struct({...}, { wireNames? })`, `b.fixedStruct({...})` | plain object |
| `#[blubber::record]` enum | `b.enum([...])`, `b.fixedEnum([...], { padded? })` | `{ __kind, ... }` (`blubber-codegen` wraps payload variants under `{ __kind, value }`) |

## Fetch and verify accounts with `@solana/kit` (`blubber-client/kit`)

Bind an account schema or registry to its owning `programAddress` with `kitAccount` / `kitRegistry`. Every decode, view, and fetch guard checks `programAddress === expected`, `!executable`, `lamports > 0n` (`Closed`), valid wire version (`UnsupportedVersion`), not closed (`!FLAG_CLOSED`), not CPI-locked (`!FLAG_CPI_LOCK`), `disc !== [0xFF; 8]`, and copies account bytes into a private owned buffer snapshot:

```ts
import { createSolanaRpc, address } from '@solana/kit';
import { kitAccount, kitRegistry } from 'blubber-client/kit';
import { Queue, AccountsRegistry } from './schema.js';

const rpc = createSolanaRpc('https://api.devnet.solana.com');
const programAddress = address('<YOUR_PROGRAM_ADDRESS>');

const queues = kitAccount(Queue, programAddress);
const account = await queues.fetch(rpc, queueAddress);
const headers = await queues.fetchProgramFixedPrefixes(rpc, { where: { authority: account.data.authority } });

const reg = kitRegistry(AccountsRegistry, programAddress);
const all = await reg.fetchProgram(rpc, { onUnknown: 'skip' });
```

## Lossless JSON (`blubber-client/json`)

```ts
import { toJsonValue, fromJsonValue, type InferJson } from 'blubber-client/json';
import { Queue } from './schema.js';

const wire: InferJson<typeof Queue> = toJsonValue(Queue, data);
const restored = fromJsonValue(Queue, JSON.parse(JSON.stringify(wire)));
```

`toJsonValue` and `fromJsonValue` round-trip `u64`/`u128`/`i64`/`i128` as decimal strings, non-finite floats and `-0` as `'NaN' | 'Infinity' | '-Infinity' | '-0'`, maps as `[K, V][]`, and sets as `K[]`.

## Errors

`BlubberErrorCode` mirrors `blubber_core::ErrorKind` (`0xB101`..`0xB126`, including `UnsupportedVersion = 0xB123`, `InvalidFlags = 0xB124`, `CpiLocked = 0xB125`, and `PageCapacity = 0xB126`). Every `BlubberError` exposes `kind`, `code`, `offset`, `path`, and optional `detail`.

## Licence

Apache-2.0. See `LICENSE`.
