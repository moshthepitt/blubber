import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import { base58 } from '@scure/base';
import {
  b,
  BlubberErrorCode,
  computeAccountIdentity,
  identityPreimage,
  isBlubberError,
  viewAccount,
  viewAccountVerified,
  type AnyAccountSchema,
  type BlubberErrorKind,
} from 'blubber-client';
import { fromJsonValue, toJsonValue } from 'blubber-client/json';

const toHex = (u: Uint8Array): string => Buffer.from(u).toString('hex');
const fromHex = (h: string): Uint8Array => Uint8Array.from(Buffer.from(h, 'hex'));

interface IdentityVector {
  readonly name: string;
  readonly schema_key: string;
  readonly namespace: string;
  readonly epoch: number;
  readonly is_discriminator_override: boolean;
  readonly fixed_prefix_len: number;
  readonly min_account_len: number;
  readonly descriptor_hex: string;
  readonly preimage_hex: string;
  readonly derived_discriminator_hex: string;
  readonly discriminator_hex: string;
}

interface IdentityVectorsFile {
  readonly format_version: number;
  readonly wire_version: number;
  readonly vectors: readonly IdentityVector[];
}

interface ValidCodecVector {
  readonly name: string;
  readonly schema: string;
  readonly discriminator_hex: string;
  readonly used_len: number;
  readonly storage_len: number;
  readonly edit_gen: number;
  readonly exact_reencode: boolean;
  readonly bytes_hex: string;
  readonly expected_json: Record<string, unknown>;
}

interface InvalidCodecVector {
  readonly name: string;
  readonly schema: string;
  readonly bytes_hex: string;
  readonly error_kind: BlubberErrorKind;
  readonly error_code: number;
  readonly offset: number | null;
}

interface CodecVectorsFile {
  readonly format_version: number;
  readonly wire_version: number;
  readonly valid: readonly ValidCodecVector[];
  readonly invalid: readonly InvalidCodecVector[];
}

// ============================================================================
// Exact TypeScript Mirrors of `crates/blubber/tests/ts_parity.rs` Schemas
// ============================================================================

const OrderId = b.newtype('OrderId', b.u64(), 0);
const EpochOrderId = b.newtype('epoch_order_id', b.u64(), 2);
const MemberId = b.newtype('MemberId', b.u16(), 0);

const FixedLimits = b.fixedStruct(
  { enabled: b.bool(), limit: b.u16() },
  { wireNames: { limit: 'max_limit' } },
);
const DemoLimits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
const VarRecord = b.struct({ name: b.str(), tags: b.list(b.u32()) });

const EqualSide = b.fixedEnum(
  [b.tuple('Bid', 0, b.u32()), b.tuple('Ask', 1, b.f32())],
  { wireNames: { Ask: 'sell_px' } },
);

const PaddedEvent = b.fixedEnum(
  [
    b.unit('Empty', 0),
    b.tuple('Tick', 1, b.u64()),
    b.tuple('Dual', 2, b.u16(), b.u16()),
    b.variant('Fill', 3, { price: b.u64(), maker: b.bool() }),
  ],
  { padded: true },
);

const VarStatus = b.enum(
  [
    b.unit('Idle', 0),
    b.tuple('Filled', 1, b.u64()),
    b.tuple('Cancelled', 2, b.u32(), b.str()),
    b.variant('Active', 3, { score: b.u64(), memo: b.str() }, { wireNames: { memo: 'note' } }),
  ],
  { wireNames: { Filled: 'filled_total' } },
);

const DemoStatus = b.enum([
  b.unit('Idle', 0),
  b.variant('Active', 1, { score: b.u64(), memo: b.str() }),
]);

const ScalarsAcct = b.account('parity.v2.scalars', {
  u8_v: b.u8(),
  u16_v: b.u16(),
  u32_v: b.u32(),
  u64_v: b.u64(),
  u128_v: b.u128(),
  i8_v: b.i8(),
  i16_v: b.i16(),
  i32_v: b.i32(),
  i64_v: b.i64(),
  i128_v: b.i128(),
  flag: b.bool(),
  f32_v: b.f32(),
  f64_v: b.f64(),
  addr: b.address(),
  arr: b.array(b.u16(), 4),
  nested_arr: b.array(b.array(b.u16(), 2), 3),
  opt_fix: b.fixedOption(b.u32()),
  oid: OrderId,
  epoch_oid: EpochOrderId,
  limits: FixedLimits,
  side: EqualSide,
  event: PaddedEvent,
});

const AllTagsAcct = b.account(
  'parity.v2.all_tags',
  {
    u8_v: b.u8(),
    i16_v: b.i16(),
    flag: b.bool(),
    addr: b.address(),
    arr: b.array(b.u16(), 4),
    oid: OrderId,
    f32_v: b.f32(),
    f64_v: b.f64(),
    opt_fix: b.fixedOption(b.u32()),
    limits: FixedLimits,
    side: EqualSide,
    event: PaddedEvent,
    text: b.str(),
    opt_var: b.option(b.str()),
    list_u64: b.list(b.u64()),
    list_rec: b.list(VarRecord),
    list_str: b.list(b.str()),
    map_flat: b.map(b.address(), b.u64()),
    map_signed_var: b.map(b.i32(), b.str()),
    map_str_u64: b.map(b.str(), b.u64()),
    map_str_str: b.map(b.str(), b.str()),
    set_flat: b.set(b.address()),
    set_str: b.set(b.str()),
    status: VarStatus,
  },
  { epoch: 3 },
);

const ChunkedStressAcct = b.account(
  'parity.v2.chunked_stress',
  {
    tag: b.u32(),
    log: b.list(b.str()),
    str_u64: b.map(b.str(), b.u64()),
    str_str: b.map(b.str(), b.str()),
    str_set: b.set(b.str()),
  },
  { epoch: 1 },
);

const WireNameA = b.account(
  'parity.v2.wire_name',
  { fees: b.array(b.u16(), 4), note: b.str() },
  { epoch: 1, wireNames: { fees: 'fee_schedule', note: 'memo_txt' } },
);

const WireNameB = b.account(
  'parity.v2.wire_name',
  { renamed_fees: b.array(b.u16(), 4), renamed_note: b.str() },
  { epoch: 1, wireNames: { renamed_fees: 'fee_schedule', renamed_note: 'memo_txt' } },
);

const AddrIdentityAcct = b.account('parity.v2.addr_vs_arr', { x: b.address() });
const ArrIdentityAcct = b.account('parity.v2.addr_vs_arr', { x: b.array(b.u8(), 32) });

const RawU64IdentityAcct = b.account('parity.v2.newtype_sep', { x: b.u64() });
const OrderIdIdentityAcct = b.account('parity.v2.newtype_sep', { x: OrderId });
const EpochOrderIdIdentityAcct = b.account('parity.v2.newtype_sep', { x: EpochOrderId });

const CustomDiscAcct = b.account(
  'parity.v2.custom_disc',
  { owner: b.address(), count: b.u64() },
  { epoch: 1, discriminator: new Uint8Array([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]) },
);

const QuickstartQueueMirror = b.account('Queue', {
  authority: b.address(),
  values: b.list(b.u64()),
});

const DemoMyAccountMirror = b.account('MyAccount', {
  authority: b.address(),
  counter: b.u64(),
  limits: DemoLimits,
  opt_code: b.fixedOption(b.u32()),
  records: b.list(VarRecord),
  log: b.list(b.str()),
  balances: b.map(b.address(), b.u64()),
  labels: b.map(b.str(), b.str()),
  members: b.set(MemberId),
  tags: b.set(b.str()),
  note: b.str(),
  memo: b.option(b.str()),
  status: DemoStatus,
});

const SCHEMAS: Readonly<Record<string, AnyAccountSchema>> = {
  scalars: ScalarsAcct,
  all_15_tags: AllTagsAcct,
  chunked_stress: ChunkedStressAcct,
  wire_name_a: WireNameA,
  wire_name_b: WireNameB,
  addr_tag4: AddrIdentityAcct,
  arr_u8_32_tag12: ArrIdentityAcct,
  newtype_raw_u64: RawU64IdentityAcct,
  newtype_order_id: OrderIdIdentityAcct,
  newtype_epoch_order_id: EpochOrderIdIdentityAcct,
  custom_disc: CustomDiscAcct,
  quickstart_queue: QuickstartQueueMirror,
  demo_my_account: DemoMyAccountMirror,
};

const IDENTITY_VECTORS: IdentityVectorsFile = JSON.parse(
  readFileSync(new URL('../../../verification/identity-vectors.json', import.meta.url), 'utf8'),
);

const CODEC_VECTORS: CodecVectorsFile = JSON.parse(
  readFileSync(new URL('../../../verification/codec-vectors.json', import.meta.url), 'utf8'),
);

// ============================================================================
// 1. Identity v2 Bit-for-Bit Parity (All 15 WireDescriptor Tags)
// ============================================================================

describe('Rust↔TS Parity: Identity vectors (verification/identity-vectors.json)', () => {
  it('matches every Rust WireDescriptor (tags 1..=15), SHA-256 preimage, discriminator, and layout metadata bit-for-bit', () => {
    assert.equal(IDENTITY_VECTORS.format_version, 3);
    assert.equal(IDENTITY_VECTORS.wire_version, 2);
    assert.ok(IDENTITY_VECTORS.vectors.length >= 13);

    for (const v of IDENTITY_VECTORS.vectors) {
      const acct = SCHEMAS[v.schema_key];
      assert.ok(acct, `missing TS schema mirror for identity vector ${v.name} (${v.schema_key})`);

      assert.equal(acct.namespace, v.namespace, `${v.name}: namespace`);
      assert.equal(acct.epoch, v.epoch, `${v.name}: epoch`);
      assert.equal(acct.fixedPrefixLen, v.fixed_prefix_len, `${v.name}: fixedPrefixLen`);
      assert.equal(acct.minAccountLen, v.min_account_len, `${v.name}: minAccountLen`);

      assert.equal(toHex(acct.wireDescriptorBytes), v.descriptor_hex, `${v.name}: wireDescriptorBytes`);
      const preimage = identityPreimage(v.namespace, v.epoch, acct.wireDescriptorBytes);
      assert.equal(toHex(preimage), v.preimage_hex, `${v.name}: identityPreimage`);
      const derived = computeAccountIdentity(v.namespace, v.epoch, acct.wireDescriptorBytes);
      assert.equal(toHex(derived), v.derived_discriminator_hex, `${v.name}: derived discriminator`);
      assert.equal(acct.discriminatorHex, v.discriminator_hex, `${v.name}: discriminatorHex`);
    }

    assert.equal(WireNameA.discriminatorHex, WireNameB.discriminatorHex);
    assert.notEqual(AddrIdentityAcct.discriminatorHex, ArrIdentityAcct.discriminatorHex);
    assert.notEqual(RawU64IdentityAcct.discriminatorHex, OrderIdIdentityAcct.discriminatorHex);
    assert.notEqual(OrderIdIdentityAcct.discriminatorHex, EpochOrderIdIdentityAcct.discriminatorHex);
  });
});

// ============================================================================
// 2. Wire v2 Valid Codec Parity (core.ts + viewAccountVerified + viewAccount + json.ts)
// ============================================================================

describe('Rust↔TS Parity: Valid Wire v2 codec vectors (verification/codec-vectors.json)', () => {
  it('decodes, views, JSON-roundtrips, and re-encodes every Rust v0.8 vector bit-for-bit', () => {
    assert.equal(CODEC_VECTORS.format_version, 3);
    assert.equal(CODEC_VECTORS.wire_version, 2);
    assert.ok(CODEC_VECTORS.valid.length >= 12);

    for (const v of CODEC_VECTORS.valid) {
      const acct = SCHEMAS[v.schema];
      assert.ok(acct, `missing TS schema mirror for valid vector ${v.name} (${v.schema})`);
      assert.equal(acct.discriminatorHex, v.discriminator_hex, `${v.name}: discriminator`);

      const rustBytes = fromHex(v.bytes_hex);
      assert.equal(rustBytes.length, v.storage_len, `${v.name}: storage_len`);

      // 1. core.ts decodeEnvelope
      const env = acct.decodeEnvelope(rustBytes);
      assert.equal(env.usedLen, v.used_len, `${v.name}: usedLen`);
      assert.equal(env.storageLen, v.storage_len, `${v.name}: storageLen`);
      assert.equal(env.spareLen, v.storage_len - v.used_len, `${v.name}: spareLen`);
      assert.equal(env.editGen, v.edit_gen, `${v.name}: editGen`);
      assert.equal(toHex(env.discriminator), v.discriminator_hex, `${v.name}: env.discriminator`);

      // 2. json.ts lossless parity against Rust expected_json
      const actualJson = JSON.parse(JSON.stringify(toJsonValue(acct, env.data)));
      assert.deepEqual(actualJson, v.expected_json, `${v.name}: decoded JSON mismatch`);
      const fromJson = fromJsonValue(acct, actualJson);
      assert.deepEqual(
        JSON.parse(JSON.stringify(toJsonValue(acct, fromJson))),
        v.expected_json,
        `${v.name}: json roundtrip mismatch`,
      );

      // 3. viewAccountVerified + lazy viewAccount parity + lazy collection accessors
      const view = viewAccountVerified(acct, rustBytes);
      assert.equal(view.usedLen, v.used_len, `${v.name}: view.usedLen`);
      assert.equal(view.storageLen, v.storage_len, `${v.name}: view.storageLen`);
      assert.equal(view.editGen, v.edit_gen, `${v.name}: view.editGen`);
      assert.deepEqual(
        JSON.parse(JSON.stringify(toJsonValue(acct, view.toObject()))),
        v.expected_json,
        `${v.name}: viewAccountVerified.toObject mismatch`,
      );

      if (v.schema === 'chunked_stress') {
        const cv = viewAccount(ChunkedStressAcct, rustBytes);
        const expectedLog = v.expected_json.log as string[];
        const strU64Entries = v.expected_json.str_u64 as [string, string][];
        const strStrEntries = v.expected_json.str_str as [string, string][];
        const setEntries = v.expected_json.str_set as string[];

        const logView = cv.get('log');
        assert.equal(logView.len, expectedLog.length, `${v.name}: log.len`);
        for (let i = 0; i < expectedLog.length; i++) {
          assert.equal(logView.get(i), expectedLog[i], `${v.name}: log.get(${i})`);
        }

        const u64View = cv.get('str_u64');
        assert.equal(u64View.len, strU64Entries.length, `${v.name}: str_u64.len`);
        for (const [k, val] of strU64Entries) {
          assert.equal(u64View.has(k), true, `${v.name}: str_u64.has(${k})`);
          assert.equal(u64View.get(k), BigInt(val), `${v.name}: str_u64.get(${k})`);
        }
        assert.equal(u64View.get('__absent__'), undefined);

        const strView = cv.get('str_str');
        assert.equal(strView.len, strStrEntries.length, `${v.name}: str_str.len`);
        for (const [k, val] of strStrEntries) {
          assert.equal(strView.has(k), true, `${v.name}: str_str.has(${k})`);
          assert.equal(strView.get(k), val, `${v.name}: str_str.get(${k})`);
        }
        assert.equal(strView.get('__absent__'), undefined);

        const setView = cv.get('str_set');
        assert.equal(setView.len, setEntries.length, `${v.name}: str_set.len`);
        for (const k of setEntries) {
          assert.equal(setView.has(k), true, `${v.name}: str_set.has(${k})`);
        }
        assert.equal(setView.has('__absent__'), false);
      }

      // 4. Re-encode parity
      if (v.exact_reencode) {
        const reencoded = acct.encode(env.data, {
          storageLen: v.storage_len,
          editGen: v.edit_gen,
        });
        assert.equal(toHex(reencoded), v.bytes_hex, `${v.name}: bit-for-bit re-encode mismatch`);

        const reencodedFromJson = acct.encode(fromJson, {
          storageLen: v.storage_len,
          editGen: v.edit_gen,
        });
        assert.equal(toHex(reencodedFromJson), v.bytes_hex, `${v.name}: JSON->encode bit-for-bit mismatch`);
      } else {
        // Multi-chunk collections built via online splits: TS encodes canonical 32-packed chunks,
        // which must decode & view identically and re-encode bit-for-bit idempotently.
        const tsEncoded = acct.encode(env.data, { editGen: v.edit_gen });
        const tsEnv = acct.decodeEnvelope(tsEncoded);
        assert.equal(tsEnv.editGen, v.edit_gen);
        assert.deepEqual(
          JSON.parse(JSON.stringify(toJsonValue(acct, tsEnv.data))),
          v.expected_json,
          `${v.name}: TS multi-chunk decode mismatch`,
        );
        const tsView = viewAccountVerified(acct, tsEncoded);
        assert.deepEqual(
          JSON.parse(JSON.stringify(toJsonValue(acct, tsView.toObject()))),
          v.expected_json,
          `${v.name}: TS multi-chunk viewAccountVerified mismatch`,
        );
        const tsReencoded = acct.encode(tsEnv.data, { editGen: v.edit_gen });
        assert.equal(toHex(tsReencoded), toHex(tsEncoded), `${v.name}: TS multi-chunk re-encode idempotency`);
      }
    }
  });
});

// ============================================================================
// 3. Negative Corrupt-Byte Parity (Exact ErrorKind + Code + Offset)
// ============================================================================

describe('Rust↔TS Parity: Corrupt-byte negative vectors (exact ErrorKind & offset)', () => {
  it('matches Rust ErrorKind, custom code, and exact byte offset on every corrupt vector', () => {
    assert.ok(CODEC_VECTORS.invalid.length >= 35);

    for (const v of CODEC_VECTORS.invalid) {
      const acct = SCHEMAS[v.schema];
      assert.ok(acct, `missing TS schema mirror for invalid vector ${v.name} (${v.schema})`);
      const bad = fromHex(v.bytes_hex);

      // decode()
      let decodeErr: unknown;
      try {
        acct.decode(bad);
      } catch (e) {
        decodeErr = e;
      }
      assert.ok(
        isBlubberError(decodeErr, v.error_kind),
        `${v.name} (decode): expected ${v.error_kind}, got ${String(decodeErr)}`,
      );
      assert.equal(decodeErr.code, v.error_code, `${v.name} (decode): error_code`);
      assert.equal(decodeErr.code, BlubberErrorCode[v.error_kind], `${v.name} (decode): BlubberErrorCode`);
      assert.equal(decodeErr.offset, v.offset, `${v.name} (decode): offset mismatch`);

      // tryDecode()
      const tried = acct.tryDecode(bad);
      assert.equal(tried.ok, false, `${v.name} (tryDecode): expected ok=false`);
      assert.equal(tried.error.kind, v.error_kind, `${v.name} (tryDecode): kind`);
      assert.equal(tried.error.code, v.error_code, `${v.name} (tryDecode): code`);
      assert.equal(tried.error.offset, v.offset, `${v.name} (tryDecode): offset`);

      // viewAccountVerified() (full-scan)
      let viewErr: unknown;
      try {
        viewAccountVerified(acct, bad);
      } catch (e) {
        viewErr = e;
      }
      assert.ok(
        isBlubberError(viewErr, v.error_kind),
        `${v.name} (viewAccountVerified): expected ${v.error_kind}, got ${String(viewErr)}`,
      );
      assert.equal(viewErr.code, v.error_code, `${v.name} (viewAccountVerified): code`);
      assert.equal(viewErr.offset, v.offset, `${v.name} (viewAccountVerified): offset`);
    }
  });
});

// ============================================================================
// 4. Deterministic Pseudo-Random Cross-Language Fuzz Roundtrip (250 cases)
// ============================================================================

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b_79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

describe('Deterministic Wire v2 fuzz roundtrip (250 randomized complex accounts)', () => {
  it('verifies decode(encode(v)) == v, viewAccount/viewAccountVerified parity, and lossless JSON parity across 250 cases', () => {
    const rng = mulberry32(0x2026_0700);
    const randInt = (lo: number, hi: number): number => lo + Math.floor(rng() * (hi - lo + 1));
    const randU64 = (): bigint => (BigInt(randInt(0, 0xffff_ffff)) << 32n) | BigInt(randInt(0, 0xffff_ffff));
    const randAddr = (seed: number): string => {
      const b32 = new Uint8Array(32);
      for (let i = 0; i < 32; i++) b32[i] = ((seed * 37 + i * 17) ^ randInt(0, 255)) & 0xff;
      return base58.encode(b32);
    };
    const WORDS = ['', 'a', 'hello', '🦀', '世界', 'blubber-v2', 'café', '🚀🔥', 'x'.repeat(17)];
    const randStr = (): string => {
      const parts = randInt(0, 3);
      let s = '';
      for (let i = 0; i < parts; i++) s += WORDS[randInt(0, WORDS.length - 1)]!;
      return s;
    };
    const randF32 = (): number => {
      const pick = randInt(0, 7);
      if (pick === 0) return Number.NaN;
      if (pick === 1) return Infinity;
      if (pick === 2) return -Infinity;
      if (pick === 3) return -0;
      return Math.fround((rng() - 0.5) * 1000);
    };
    const randF64 = (): number => {
      const pick = randInt(0, 7);
      if (pick === 0) return Number.NaN;
      if (pick === 1) return Infinity;
      if (pick === 2) return -Infinity;
      if (pick === 3) return -0;
      return (rng() - 0.5) * 1e9;
    };

    const ITERATIONS = 250;
    for (let iter = 0; iter < ITERATIONS; iter++) {
      const sideKind = randInt(0, 1);
      const side = sideKind === 0
        ? ({ __kind: 'Bid' as const, value: randInt(0, 0xffff_ffff) })
        : ({ __kind: 'Ask' as const, value: randF32() });

      const evKind = randInt(0, 3);
      const event = evKind === 0
        ? ({ __kind: 'Empty' as const })
        : evKind === 1
          ? ({ __kind: 'Tick' as const, value: randU64() })
          : evKind === 2
            ? ({ __kind: 'Dual' as const, 0: randInt(0, 65535), 1: randInt(0, 65535) })
            : ({ __kind: 'Fill' as const, price: randU64(), maker: randInt(0, 1) === 1 });

      const stKind = randInt(0, 3);
      const status = stKind === 0
        ? ({ __kind: 'Idle' as const })
        : stKind === 1
          ? ({ __kind: 'Filled' as const, value: randU64() })
          : stKind === 2
            ? ({ __kind: 'Cancelled' as const, 0: randInt(0, 0xffff_ffff), 1: randStr() })
            : ({ __kind: 'Active' as const, score: randU64(), memo: randStr() });

      const mapFlatLen = randInt(0, 6);
      const mapFlatKeys = new Set<string>();
      while (mapFlatKeys.size < mapFlatLen) mapFlatKeys.add(randAddr(iter * 10 + mapFlatKeys.size));
      const map_flat: [string, bigint][] = [...mapFlatKeys].map((k) => [k, randU64()]);

      const signedLen = randInt(0, 6);
      const signedKeys = new Set<number>();
      while (signedKeys.size < signedLen) signedKeys.add(randInt(-5000, 5000));
      const map_signed_var: [number, string][] = [...signedKeys].map((k) => [k, randStr()]);

      // Every 5th iteration pushes > 32 entries into chunked collections to exercise multi-chunk B = 32!
      const multiChunk = iter % 5 === 0;
      const strU64Len = multiChunk ? randInt(33, 42) : randInt(0, 5);
      const map_str_u64: [string, bigint][] = Array.from({ length: strU64Len }, (_, j) => [
        `u${iter}_${j.toString().padStart(2, '0')}`,
        randU64(),
      ]);

      const strStrLen = multiChunk ? randInt(33, 42) : randInt(0, 5);
      const map_str_str: [string, string][] = Array.from({ length: strStrLen }, (_, j) => [
        j === 0 && multiChunk ? `long_${'k'.repeat(255)}_${iter}` : `k${iter}_${j}_${WORDS[j % WORDS.length]!}`,
        randStr(),
      ]);

      const setFlatLen = randInt(0, 5);
      const setFlatKeys = new Set<string>();
      while (setFlatKeys.size < setFlatLen) setFlatKeys.add(randAddr(iter * 53 + setFlatKeys.size));
      const set_flat = [...setFlatKeys];

      const setStrLen = multiChunk ? randInt(33, 42) : randInt(0, 5);
      const set_str = Array.from({ length: setStrLen }, (_, j) => `s${iter}_${j.toString().padStart(2, '0')}`);

      const listStrLen = multiChunk ? randInt(33, 45) : randInt(0, 8);
      const list_str = Array.from({ length: listStrLen }, () => randStr());

      const listRecLen = randInt(0, 4);
      const list_rec = Array.from({ length: listRecLen }, () => ({
        name: randStr(),
        tags: Array.from({ length: randInt(0, 4) }, () => randInt(0, 0xffff_ffff)),
      }));

      const value = {
        u8_v: randInt(0, 255),
        i16_v: randInt(-32768, 32767),
        flag: randInt(0, 1) === 1,
        addr: randAddr(iter),
        arr: [randInt(0, 65535), randInt(0, 65535), randInt(0, 65535), randInt(0, 65535)],
        oid: randU64(),
        f32_v: randF32(),
        f64_v: randF64(),
        opt_fix: randInt(0, 1) === 1 ? randInt(0, 0xffff_ffff) : null,
        limits: { enabled: randInt(0, 1) === 1, limit: randInt(0, 65535) },
        side,
        event,
        text: randStr(),
        opt_var: randInt(0, 1) === 1 ? randStr() : null,
        list_u64: Array.from({ length: randInt(0, 6) }, () => randU64()),
        list_rec,
        list_str,
        map_flat,
        map_signed_var,
        map_str_u64,
        map_str_str,
        set_flat,
        set_str,
        status,
      };

      const editGen = randInt(0, 0xffff);
      const encoded = AllTagsAcct.encode(value, { editGen });
      const spare = randInt(0, 64);
      const padded = AllTagsAcct.encode(value, { editGen, storageLen: encoded.length + spare });

      // 1. Decode roundtrip & bit-for-bit re-encode
      const env = AllTagsAcct.decodeEnvelope(padded);
      assert.equal(env.usedLen, encoded.length);
      assert.equal(env.storageLen, encoded.length + spare);
      assert.equal(env.spareLen, spare);
      assert.equal(env.editGen, editGen);

      const reencoded = AllTagsAcct.encode(env.data, { editGen, storageLen: padded.length });
      assert.equal(toHex(reencoded), toHex(padded), `iter ${iter}: re-encode mismatch`);

      // 2. Verified & lazy view parity + spot-check chunked collection views
      const view = viewAccountVerified(AllTagsAcct, padded);
      const canonicalJson = JSON.parse(JSON.stringify(toJsonValue(AllTagsAcct, env.data)));
      assert.deepEqual(
        JSON.parse(JSON.stringify(toJsonValue(AllTagsAcct, view.toObject()))),
        canonicalJson,
        `iter ${iter}: viewAccountVerified mismatch`,
      );
      if (map_str_u64.length > 0) {
        const [k, v0] = map_str_u64[map_str_u64.length - 1]!;
        assert.equal(view.get('map_str_u64').get(k), v0, `iter ${iter}: map_str_u64 view.get`);
      }
      if (map_str_str.length > 0) {
        const [k, v0] = map_str_str[0]!;
        assert.equal(view.get('map_str_str').get(k), v0, `iter ${iter}: map_str_str view.get`);
      }
      if (set_str.length > 0) {
        assert.equal(view.get('set_str').has(set_str[set_str.length - 1]!), true, `iter ${iter}: set_str view.has`);
      }
      if (list_str.length > 0) {
        const idx = Math.floor(list_str.length / 2);
        assert.equal(view.get('list_str').get(idx), list_str[idx], `iter ${iter}: list_str view.get`);
      }

      // 3. Lossless JSON roundtrip -> bit-for-bit identical bytes
      const fromJson = fromJsonValue(AllTagsAcct, canonicalJson);
      const reencodedJson = AllTagsAcct.encode(fromJson, { editGen, storageLen: padded.length });
      assert.equal(toHex(reencodedJson), toHex(padded), `iter ${iter}: JSON->encode mismatch`);
    }
  });
});
