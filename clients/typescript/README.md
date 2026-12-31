# `blubber-client`

Read, encode and lazily view [Blubber](https://github.com/moshthepitt/blubber) Solana accounts in TypeScript, and fetch them safely with `@solana/kit`.

- **Tiny single JS/TS bundle:** under `10 KiB` gzipped (`<= 10,240 B`, no `node:*` built-ins or `Buffer`; 2 audited pure-JS deps: `@noble/hashes` and `@scure/base`) for browser, Node, Bun and Deno. Optional `blubber-client/kit` and `blubber-client/json` subpaths are under 2 KiB gzipped each.
- **Generated straight from Rust:** Run `blubber-codegen` to emit `schema.ts`, `@solana/kit` helpers, and Codama adapters directly from compiled Rust types, with discriminator and layout checks baked in.
- **Lazy views by default:** Read one field or map entry straight from raw account bytes in `O(1)` header time, validating each touched path on demand, or run a full upfront scan with `viewVerified`.

## Install

```bash
npm install blubber-client
npm install @solana/kit          # Optional: RPC helpers in blubber-client/kit (Kit 8 or 9)
cargo install blubber-codegen    # Optional: generate schema.ts straight from Rust
```

## Quickstart

### 1. Generate from Rust and fetch with `@solana/kit`

Export `blubber-schema.json` from a host test (`blubber::export_schema_json`, or `blubber::export_schema_json_with_types` to include standalone instruction enums and records; requires `alloc`), then run:

```bash
blubber-codegen --kit --out-ts ts/schema.ts blubber-schema.json
```

Every `blubber-client/kit` fetch and decode checks `programAddress`, `!executable`, `lamports > 0n`, format version, not closed (filtering `[0xFF; 8]` tombstones and `FLAG_CLOSED` by default; pass `{ includeClosed: true }` to inspect tombstoned accounts), not CPI-locked, and copies bytes into a private snapshot before returning data:

```ts
import { createSolanaRpc, address } from '@solana/kit';
import { kitAccount, kitRegistry } from 'blubber-client/kit';
import { Queue, AccountsRegistry } from './schema.js';

const rpc = createSolanaRpc('https://api.devnet.solana.com');
const programAddress = address('<YOUR_PROGRAM_ADDRESS>');

const queues = kitAccount(Queue, programAddress);
const account = await queues.fetch(rpc, queueAddress);
const headers = await queues.fetchProgramFixedPrefixes(rpc, { where: { authority: account.data.authority } }); // fixed prefix only

const registry = kitRegistry(AccountsRegistry, programAddress);
const all = await registry.fetchProgram(rpc, { onUnknown: 'skip' }); // skips closed tombstones by default
```

### 2. Decode, encode and lazy-view raw account bytes

```ts
import { encodeAccountInto, viewAccount, viewAccountVerified } from 'blubber-client';
import { Queue } from './schema.js';

const data = Queue.decode(rawAccountBytes);                          // ignores spare tail bytes
const bytes = Queue.encode(data, { storageLen: 512, editGen: 1 });   // reserves spare capacity
const end = encodeAccountInto(Queue, data, targetBuffer, 0);         // validates before writing byte 0

const lazy = viewAccount(Queue, bytes);                              // O(1) header check + on-demand field validation (also Queue.view(bytes))
const first = lazy.get('values').get(0);
lazy.validate();                                                     // optional full scan later

const verified = viewAccountVerified(Queue, bytes);                  // snapshots + full upfront validation (also Queue.viewVerified(bytes))
```

### 3. Encode and decode standalone values and instructions

Every `b.*` schema (including generated `#[blubber::record]` instruction enums) has `.encode`, `.decode`, `.tryDecode`, and `.codec` (`@solana/codecs` / Codama compatible):

```ts
import { kitInstruction } from 'blubber-client/kit';
import { MarketIxSchema } from './schema.js';

const bytes = MarketIxSchema.encode({ __kind: 'Deposit', amount: 500n });
const decoded = MarketIxSchema.decode(bytes);

const marketIx = kitInstruction(MarketIxSchema, programAddress);
const ix = marketIx.build(accounts, { __kind: 'Deposit', amount: 500n });
const parsed = marketIx.decode(ix); // checks programAddress before decoding
```

### 4. Hand-written schemas (without codegen)

```ts
import { b, type Infer } from 'blubber-client';

export const Queue = b.account('Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
  notes: b.list(b.str()),
  book: b.map(b.str(), b.u64()),
}).assertContract({ discriminatorHex: '<Queue::DISCRIMINATOR hex>', minAccountLen: 68, fixedPrefixLen: 32 });

export type QueueData = Infer<typeof Queue>;
```

## Supported types

| Rust type | `blubber-client` builder | JavaScript value |
| --- | --- | --- |
| `u8`..`u32`, `i8`..`i32` | `b.u8()`..`b.i32()` | `number` |
| `u64`, `u128`, `i64`, `i128` | `b.u64()`..`b.i128()` | `bigint` |
| `bool`, `f32`, `f64` | `b.bool()`, `b.f32()`, `b.f64()` | `boolean`, `number` (normalised NaN) |
| `Address`, `WireAddress` | `b.address()` | base58 `Address` string |
| `[T; N]` (`N >= 1`) | `b.array(T, N)` | `readonly T[]` (accepts `Uint8Array` for `[u8; N]`) |
| `#[blubber::newtype(repr = T)]` | `b.newtype(wireName, T, epoch?)` | same as `T` (distinct account identity) |
| `Str` | `b.str()` | `string` (native `fatal: true` UTF-8) |
| `Option<T>`, `FixedOption<T>` | `b.option(T, { tagged? })`, `b.fixedOption(T, { tagged? })` | `T \| null` or `TaggedOption<T>` |
| `List<T>` | `b.list(T)` | `readonly T[]` |
| `Map<K, V>` | `b.map(K, V, { as? })` | `readonly [K, V][]` or `ReadonlyMap<K, V>` (`{ as: 'map' }`) |
| `Set<K>` | `b.set(K, { as? })` | `readonly K[]` or `ReadonlySet<K>` (`{ as: 'set' }`) |
| `#[blubber::record]` / `#[blubber::record(fixed)]` | `b.struct({...}, { wireNames? })`, `b.fixedStruct({...})` | plain object |
| `#[blubber::record]` enum | `b.enum([...])`, `b.fixedEnum([...], { padded? })` | `{ __kind }` (unit), `{ __kind, value }` (single-field tuple), `{ __kind, 0, 1, ... }` (multi-field tuple), or `{ __kind, ...fields }` (struct variant) |

## Lossless JSON (`blubber-client/json`)

```ts
import { toJsonValue, fromJsonValue, type InferJson } from 'blubber-client/json';
import { Queue } from './schema.js';

const jsonValue: InferJson<typeof Queue> = toJsonValue(Queue, data);
const restored = fromJsonValue(Queue, JSON.parse(JSON.stringify(jsonValue)));
```

Round-trips 64/128-bit integers as decimal strings, non-finite floats and `-0` as `'NaN' | 'Infinity' | '-Infinity' | '-0'`, maps in canonical sorted wire order as `[K, V][]`, and sets as `K[]`.

## Errors & Licence

`BlubberErrorCode` mirrors `blubber_core::ErrorKind` (33 contiguous variants `1..=33`, codes `0xB101`..`0xB121`). Every `BlubberError` exposes `kind`, `code`, `offset`, `path`, and optional `detail`.

Apache-2.0. See `LICENSE`.
