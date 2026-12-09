# `@blubber/client`

Strict off-chain TypeScript codec and `@solana/kit` client for Blubber Format 1 Solana accounts.

- Zero Node builtins (`Uint8Array` + `DataView` + `TextDecoder` only); runs in Node 22+, browsers, edge runtimes, and React Native.
- Strict Format 1 validation parity with `blubber-core`: exact envelope checks, canonical NaN floats, strict `0`/`1` booleans, fatal UTF-8 with BOM preservation and exact byte offsets, sorted unique map keys, and zero-padding validation (`InvalidPadding`).
- Structurally compatible with `@solana/codecs-core` `Decoder`, `Encoder`, and `Codec`.

## Install

```bash
npm install @blubber/client
# Optional, for RPC fetch helpers via @blubber/client/kit:
npm install @solana/kit
```

## Quickstart

```ts
import { b, mapGet, blubberJsonReplacer, type Infer } from '@blubber/client';

export const Limits = b.fixedStruct({
  enabled: b.bool(),
  limit: b.u16(),
});

export const RecordItem = b.struct({
  name: b.str(),
  tags: b.list(b.u32()),
});

export const MyAccount = b.account('account:MyAccount', {
  authority: b.address(),
  counter: b.u64(),
  records: b.list(RecordItem),
  balances: b.map(b.address(), b.u64()),
  labels: b.map(b.u16(), b.str()),
  note: b.str(),
  attachment: b.byteList(),
  memo: b.option(b.str()),
  limits: Limits,
}).assertContract({
  discriminatorHex: '2ffd820243a58b8d',
  minAccountLen: 92,
});

export type MyAccountData = Infer<typeof MyAccount>;

// Decode raw account bytes (ignores trailing spare capacity after used_len).
const data = MyAccount.decode(rawBytes);

// O(log n) lookup on wire-sorted map entries (works for Address, scalars, and Uint8Array keys).
const balance = mapGet(data.balances, data.authority, b.address());

// JSON serialization for bigint and Uint8Array fields.
const json = JSON.stringify(data, blubberJsonReplacer);

// Encode canonical bytes with optional reserved storage capacity.
const wire = MyAccount.encode(data, { storageLen: 256 });
```

## Contract Verification (`assertContract`)

`account.assertContract({ discriminatorHex, minAccountLen })` verifies at import time that the TypeScript schema computes the exact same 8-byte SHA-256 layout-bound discriminator and minimum account length as your Rust `#[blubber::schema(account)]` type.

## `@solana/kit` Integration (`@blubber/client/kit`)

```ts
import { createSolanaRpc, address } from '@solana/kit';
import {
  fetchBlubberAccount,
  fetchMaybeBlubberAccount,
  fetchAllBlubberAccounts,
  fetchProgramBlubberAccounts,
} from '@blubber/client/kit';
import { MyAccount } from './schema.js';

const rpc = createSolanaRpc('https://api.devnet.solana.com');
const programAddress = address('Demo111111111111111111111111111111111111111');
const accountAddress = address('11111111111111111111111111111111');

// Enforces program owner (WrongOwner) and non-executable (Unauthorized) checks.
const account = await fetchBlubberAccount(rpc, accountAddress, MyAccount, {
  programAddress,
});
console.log(account.data.note, account.blubber.usedLen, account.blubber.spareLen);

// Fetch all accounts matching the discriminator (and optional fixed-prefix field filters).
const byAuthority = await fetchProgramBlubberAccounts(rpc, programAddress, MyAccount, {
  filters: [MyAccount.memcmp('authority', account.data.authority)],
});
```

## `memcmp` Filters (Never Use `dataSize`)

Blubber accounts are variable-sized and may retain spare physical capacity beyond `used_len`. **Never filter Blubber accounts with `dataSize` RPC filters.** Always filter by the 8-byte discriminator and optional fixed-prefix fields using `account.memcmp()`:

```ts
const discFilter = MyAccount.memcmp();
const authFilter = MyAccount.memcmp('authority', authorityAddress);
const authOffset = MyAccount.fieldOffset('authority'); // 12
```

Variable-size fields cannot be passed to `memcmp()` or `fieldOffset()` and are rejected at both compile time and runtime.

## Codama Integration (`@codama/renderers-js`)

Link an account's `definedTypeLinkNode` (backed by an unsized `bytesTypeNode` in the Codama IDL) to a 5-line hooked adapter that delegates directly to `MyAccount.decoder` and `MyAccount.encoder`:

```js
// codama.mjs
import { renderVisitor } from '@codama/renderers-js';

codama.accept(
  renderVisitor('.', {
    linkOverrides: { definedTypes: { myAccountData: 'hooked' } },
  }),
);
```

```ts
// src/hooked/index.ts
import { MyAccount, type MyAccountData } from '../schema.js';
import type { InferInput } from '@blubber/client';

export type { MyAccountData };
export type MyAccountDataArgs = InferInput<typeof MyAccount>;
export const getMyAccountDataDecoder = () => MyAccount.decoder;
export const getMyAccountDataEncoder = () => MyAccount.encoder;
```

## Error Codes

`BlubberErrorCode` mirrors `blubber_core::ErrorKind` (`0xB101` through `0xB121`). Use `errorKindFromCustomCode(code)` to map on-chain `ProgramError::Custom(code)` values back to their symbolic name, and `isBlubberError(err, 'InvalidPadding')` to narrow caught errors.
