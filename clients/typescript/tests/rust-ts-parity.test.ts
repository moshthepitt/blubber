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
const VarRecord = b.struct({ name: b.str(), tags: b.flatList(b.u32()) });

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
    flat_u64: b.flatList(b.u64()),
    flat_rec: b.flatList(VarRecord),
    chunked: b.chunkedList(b.str(), 4),
    flat_map: b.flatMap(b.address(), b.u64()),
    flat_map_signed: b.flatMap(b.i32(), b.str()),
    paged_addr: b.pagedMap(b.address(), b.u64(), 256),
    paged_str: b.pagedMap(b.str(), b.str(), 256),
    flat_set: b.flatSet(b.address()),
    paged_set: b.pagedSet(b.str(), 256),
    status: VarStatus,
  },
  { epoch: 3 },
);

const PagedStressAcct = b.account(
  'parity.v2.paged_stress',
  {
    tag: b.u32(),
    addr_map: b.pagedMap(b.address(), b.u64(), 256),
    str_map: b.pagedMap(b.str(), b.str(), 256),
    str_set: b.pagedSet(b.str(), 256),
  },
  { epoch: 1 },
);

const ChunkedAcct = b.account('parity.v2.chunked', {
  id: b.u32(),
  log: b.chunkedList(b.str(), 4),
});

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
  values: b.flatList(b.u64()),
});

const DemoMyAccountMirror = b.account('MyAccount', {
  authority: b.address(),
  counter: b.u64(),
  limits: DemoLimits,
  opt_code: b.fixedOption(b.u32()),
  records: b.flatList(VarRecord),
  log: b.chunkedList(b.str(), 4),
  balances: b.flatMap(b.address(), b.u64()),
  labels: b.pagedMap(b.str(), b.str(), 256),
  members: b.flatSet(MemberId),
  tags: b.pagedSet(b.str(), 256),
  note: b.str(),
  memo: b.option(b.str()),
  status: DemoStatus,
});

const SCHEMAS: Readonly<Record<string, AnyAccountSchema>> = {
  scalars: ScalarsAcct,
  all_14_tags: AllTagsAcct,
  paged_stress: PagedStressAcct,
  chunked: ChunkedAcct,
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
// 1. Identity v2 Bit-for-Bit Parity
// ============================================================================

describe('Rust↔TS Parity: Identity v2 vectors (verification/identity-vectors.json)', () => {
  it('matches every Rust WireDescriptor v2, SHA-256 preimage, discriminator, and layout metadata bit-for-bit', () => {
    assert.equal(IDENTITY_VECTORS.format_version, 2);
    assert.equal(IDENTITY_VECTORS.wire_version, 2);
    assert.ok(IDENTITY_VECTORS.vectors.length >= 14);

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
// 2. Wire v2 Valid Codec Parity (core.ts + viewAccount + json.ts)
// ============================================================================

describe('Rust↔TS Parity: Valid Wire v2 codec vectors (verification/codec-vectors.json)', () => {
  it('decodes, views, JSON-roundtrips, and re-encodes every Rust v0.6 vector bit-for-bit', () => {
    assert.equal(CODEC_VECTORS.format_version, 2);
    assert.equal(CODEC_VECTORS.wire_version, 2);
    assert.ok(CODEC_VECTORS.valid.length >= 13);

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

      // 3. Checked-by-default viewAccount parity + lazy collection accessors
      const view = viewAccount(acct, rustBytes);
      assert.equal(view.usedLen, v.used_len, `${v.name}: view.usedLen`);
      assert.equal(view.storageLen, v.storage_len, `${v.name}: view.storageLen`);
      assert.equal(view.editGen, v.edit_gen, `${v.name}: view.editGen`);
      assert.deepEqual(
        JSON.parse(JSON.stringify(toJsonValue(acct, view.toObject()))),
        v.expected_json,
        `${v.name}: viewAccount.toObject mismatch`,
      );

      if (v.schema === 'paged_stress') {
        const pv = viewAccount(PagedStressAcct, rustBytes);
        const addrEntries = v.expected_json.addr_map as [string, string][];
        const strEntries = v.expected_json.str_map as [string, string][];
        const setEntries = v.expected_json.str_set as string[];

        const addrView = pv.get('addr_map');
        assert.equal(addrView.len, addrEntries.length, `${v.name}: addr_map.len`);
        for (const [k, val] of addrEntries) {
          assert.equal(addrView.has(k), true, `${v.name}: addr_map.has(${k})`);
          assert.equal(addrView.get(k), BigInt(val), `${v.name}: addr_map.get(${k})`);
        }
        assert.equal(addrView.get('11111111111111111111111111111111'), undefined);

        const strView = pv.get('str_map');
        assert.equal(strView.len, strEntries.length, `${v.name}: str_map.len`);
        for (const [k, val] of strEntries) {
          assert.equal(strView.has(k), true, `${v.name}: str_map.has(${k})`);
          assert.equal(strView.get(k), val, `${v.name}: str_map.get(${k})`);
        }
        assert.equal(strView.get('__absent__'), undefined);

        const setView = pv.get('str_set');
        assert.equal(setView.len, setEntries.length, `${v.name}: str_set.len`);
        for (const k of setEntries) {
          assert.equal(setView.has(k), true, `${v.name}: str_set.has(${k})`);
        }
        assert.equal(setView.has('__absent__'), false);
      }

      if (v.schema === 'chunked') {
        const cv = viewAccount(ChunkedAcct, rustBytes);
        const expectedLog = v.expected_json.log as string[];
        const logView = cv.get('log');
        assert.equal(logView.len, expectedLog.length, `${v.name}: log.len`);
        for (let i = 0; i < expectedLog.length; i++) {
          assert.equal(logView.get(i), expectedLog[i], `${v.name}: log.get(${i})`);
        }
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
        // Mode 1 B+Tree built via Rust online splits: TS encodes canonical packed Mode 1 B+Tree,
        // which must decode & view identically and re-encode bit-for-bit idempotently.
        const tsEncoded = acct.encode(env.data, { editGen: v.edit_gen });
        const tsEnv = acct.decodeEnvelope(tsEncoded);
        assert.equal(tsEnv.editGen, v.edit_gen);
        assert.deepEqual(
          JSON.parse(JSON.stringify(toJsonValue(acct, tsEnv.data))),
          v.expected_json,
          `${v.name}: TS Mode 1 decode mismatch`,
        );
        const tsView = viewAccount(acct, tsEncoded);
        assert.deepEqual(
          JSON.parse(JSON.stringify(toJsonValue(acct, tsView.toObject()))),
          v.expected_json,
          `${v.name}: TS Mode 1 viewAccount mismatch`,
        );
        const tsReencoded = acct.encode(tsEnv.data, { editGen: v.edit_gen });
        assert.equal(toHex(tsReencoded), toHex(tsEncoded), `${v.name}: TS Mode 1 re-encode idempotency`);
      }
    }
  });
});

// ============================================================================
// 3. Negative Corrupt-Byte Parity (Exact ErrorKind + Code + Offset)
// ============================================================================

describe('Rust↔TS Parity: Corrupt-byte negative vectors (exact ErrorKind & offset)', () => {
  it('matches Rust ErrorKind, custom code, and exact byte offset on every corrupt vector', () => {
    assert.ok(CODEC_VECTORS.invalid.length >= 30);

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

      // viewAccount() (checked-by-default)
      let viewErr: unknown;
      try {
        viewAccount(acct, bad);
      } catch (e) {
        viewErr = e;
      }
      assert.ok(
        isBlubberError(viewErr, v.error_kind),
        `${v.name} (viewAccount): expected ${v.error_kind}, got ${String(viewErr)}`,
      );
      assert.equal(viewErr.code, v.error_code, `${v.name} (viewAccount): code`);
      assert.equal(viewErr.offset, v.offset, `${v.name} (viewAccount): offset`);
    }
  });
});

// ============================================================================
// 4. Deterministic Pseudo-Random Cross-Language Fuzz Roundtrip (>= 200 cases)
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
  it('verifies decode(encode(v)) == v, viewAccount parity, and lossless JSON parity across 250 cases', () => {
    const rng = mulberry32(0x2026_0600);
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

      // Generate unique keys for maps/sets, crossing Mode 0 <-> Mode 1 thresholds on PagedMap/PagedSet!
      const flatMapLen = randInt(0, 6);
      const flatMapKeys = new Set<string>();
      while (flatMapKeys.size < flatMapLen) flatMapKeys.add(randAddr(iter * 10 + flatMapKeys.size));
      const flat_map: [string, bigint][] = [...flatMapKeys].map((k) => [k, randU64()]);

      const signedLen = randInt(0, 6);
      const signedKeys = new Set<number>();
      while (signedKeys.size < signedLen) signedKeys.add(randInt(-5000, 5000));
      const flat_map_signed: [number, string][] = [...signedKeys].map((k) => [k, randStr()]);

      // Every 5th iteration pushes >= 12 entries into paged_addr/paged_str/paged_set to hit Mode 1 B+Tree!
      const stressMode1 = iter % 5 === 0;
      const pagedAddrLen = stressMode1 ? randInt(10, 18) : randInt(0, 4);
      const pagedAddrKeys = new Set<string>();
      while (pagedAddrKeys.size < pagedAddrLen) pagedAddrKeys.add(randAddr(iter * 31 + pagedAddrKeys.size));
      const paged_addr: [string, bigint][] = [...pagedAddrKeys].map((k) => [k, randU64()]);

      const pagedStrLen = stressMode1 ? randInt(14, 24) : randInt(0, 5);
      const paged_str: [string, string][] = Array.from({ length: pagedStrLen }, (_, j) => [
        `k${iter}_${j}_${WORDS[j % WORDS.length]!}`,
        randStr(),
      ]);

      const flatSetLen = randInt(0, 5);
      const flatSetKeys = new Set<string>();
      while (flatSetKeys.size < flatSetLen) flatSetKeys.add(randAddr(iter * 53 + flatSetKeys.size));
      const flat_set = [...flatSetKeys];

      const pagedSetLen = stressMode1 ? randInt(18, 30) : randInt(0, 5);
      const paged_set = Array.from({ length: pagedSetLen }, (_, j) => `s${iter}_${j.toString().padStart(2, '0')}`);

      const chunkedLen = randInt(0, 14);
      const chunked = Array.from({ length: chunkedLen }, () => randStr());

      const flatRecLen = randInt(0, 4);
      const flat_rec = Array.from({ length: flatRecLen }, () => ({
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
        flat_u64: Array.from({ length: randInt(0, 6) }, () => randU64()),
        flat_rec,
        chunked,
        flat_map,
        flat_map_signed,
        paged_addr,
        paged_str,
        flat_set,
        paged_set,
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

      // 2. Checked viewAccount parity + spot-check collection views
      const view = viewAccount(AllTagsAcct, padded);
      const canonicalJson = JSON.parse(JSON.stringify(toJsonValue(AllTagsAcct, env.data)));
      assert.deepEqual(
        JSON.parse(JSON.stringify(toJsonValue(AllTagsAcct, view.toObject()))),
        canonicalJson,
        `iter ${iter}: viewAccount mismatch`,
      );
      if (paged_addr.length > 0) {
        const [k, v0] = paged_addr[0]!;
        assert.equal(view.get('paged_addr').get(k), v0, `iter ${iter}: paged_addr view.get`);
      }
      if (paged_str.length > 0) {
        const [k, v0] = paged_str[0]!;
        assert.equal(view.get('paged_str').get(k), v0, `iter ${iter}: paged_str view.get`);
      }
      if (paged_set.length > 0) {
        assert.equal(view.get('paged_set').has(paged_set[0]!), true, `iter ${iter}: paged_set view.has`);
      }
      if (chunked.length > 0) {
        const idx = Math.floor(chunked.length / 2);
        assert.equal(view.get('chunked').get(idx), chunked[idx], `iter ${iter}: chunked view.get`);
      }

      // 3. Lossless JSON roundtrip -> bit-for-bit identical bytes
      const fromJson = fromJsonValue(AllTagsAcct, canonicalJson);
      const reencodedJson = AllTagsAcct.encode(fromJson, { editGen, storageLen: padded.length });
      assert.equal(toHex(reencodedJson), toHex(padded), `iter ${iter}: JSON->encode mismatch`);
    }
  });
});
