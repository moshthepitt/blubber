import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import {
  b,
  BlubberError,
  BlubberErrorCode,
  blubberJsonReplacer,
  decodeValue,
  encodeValue,
  errorKindFromCustomCode,
  isBlubberError,
  mapGet,
  type AnyAccountSchema,
} from 'blubber-client';
import { base58 } from '@scure/base';

interface CodecVectorsFile {
  format_version: number;
  schemas: Record<string, { namespace: string; discriminator_hex: string; min_account_len: number }>;
  valid: {
    name: string;
    schema: string;
    bytes_hex: string;
    used_len: number;
    expected: Record<string, unknown>;
  }[];
  invalid: {
    name: string;
    schema: string;
    bytes_hex: string;
    error_kind: string;
    error_code: number;
    offset: number | null;
  }[];
}

const VECTORS: CodecVectorsFile = JSON.parse(
  readFileSync(new URL('../../../verification/codec-vectors.json', import.meta.url), 'utf8'),
) as CodecVectorsFile;

const DEMO_HEX = readFileSync(
  new URL('../../../crates/blubber/tests/fixtures/demo.hex', import.meta.url),
  'utf8',
);

function unhex(s: string): Uint8Array {
  const clean = s.replace(/\s+/g, '');
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  return out;
}

function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

const ScalarsAccount = b.account('vec:scalars', {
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
  raw4: b.bytes(4),
});

const TextListOptAccount = b.account('vec:text_list_opt', {
  text: b.str(),
  bytes: b.byteList(),
  nums: b.list(b.u16()),
  words: b.list(b.str()),
  opt_str: b.option(b.str()),
  opt_u32: b.option(b.u32()),
});

const MapsAccount = b.account('vec:maps', {
  m_u16: b.map(b.u16(), b.u32()),
  m_i16: b.map(b.i16(), b.str()),
  m_i64: b.map(b.i64(), b.u8()),
  m_bool: b.map(b.bool(), b.str()),
  m_raw: b.map(b.bytes(3), b.u16()),
  m_addr: b.map(b.address(), b.u64()),
});

const VarEnum = b.enum([
  b.unit('Unit', 0),
  b.tuple('OneTuple', 1, b.u32()),
  b.variant('OneNamed', 7, { msg: b.str() }),
  b.variant('MultiNamed', 20, { a: b.u16(), b: b.str(), c: b.bool() }),
]);

const EqFixedEnum = b.fixedEnum([
  b.tuple('A', 3, b.u16()),
  b.variant('B', 9, { val: b.i16() }),
]);

const PadFixedEnum = b.fixedEnum(
  [b.unit('Empty', 0), b.tuple('Flag', 1, b.bool()), b.tuple('Num', 5, b.u32())],
  { padded: true },
);

const EnumsFixedOptAccount = b.account('vec:enums_fopt', {
  var_e: VarEnum,
  eq_e: EqFixedEnum,
  pad_e: PadFixedEnum,
  fopt_u32: b.fixedOption(b.u32()),
  fopt_bool: b.fixedOption(b.bool()),
  fopt_nested: b.fixedOption(b.fixedOption(b.bool(), { tagged: true }), { tagged: true }),
});

const SCHEMAS: Record<string, AnyAccountSchema> = {
  scalars: ScalarsAccount,
  text_list_opt: TextListOptAccount,
  maps: MapsAccount,
  enums_fopt: EnumsFixedOptAccount,
};

function assertFloatMatches(actual: number, expected: unknown, label: string): void {
  if (expected === 'NaN') {
    assert.ok(Number.isNaN(actual), `${label}: expected NaN, got ${actual}`);
  } else if (expected === '-0') {
    assert.ok(Object.is(actual, -0), `${label}: expected -0, got ${actual}`);
  } else if (expected === 'Infinity') {
    assert.equal(actual, Infinity, label);
  } else if (expected === '-Infinity') {
    assert.equal(actual, -Infinity, label);
  } else {
    assert.equal(actual, expected, label);
  }
}

describe('Tier 2: codec-vectors.json Rust <-> TS parity', () => {
  it('matches discriminator and minAccountLen contract for all 4 vector schemas', () => {
    for (const [name, meta] of Object.entries(VECTORS.schemas)) {
      const schema = SCHEMAS[name]!;
      schema.assertContract({
        discriminatorHex: meta.discriminator_hex,
        minAccountLen: meta.min_account_len,
      });
    }
  });

  it('decodes and round-trips every valid Rust codec vector identically', () => {
    assert.ok(VECTORS.valid.length >= 10);
    for (const vec of VECTORS.valid) {
      const raw = unhex(vec.bytes_hex);
      const schema = SCHEMAS[vec.schema]!;
      const env = schema.decodeEnvelope(raw);
      assert.equal(env.usedLen, vec.used_len, `${vec.name}: usedLen`);
      assert.equal(env.storageLen, raw.length, `${vec.name}: storageLen`);
      assert.equal(env.spareLen, raw.length - vec.used_len, `${vec.name}: spareLen`);

      const d = env.data as Record<string, unknown>;
      const exp = vec.expected;
      if (vec.schema === 'scalars') {
        assert.equal(d.u8_v, exp.u8_v);
        assert.equal(d.u16_v, exp.u16_v);
        assert.equal(d.u32_v, exp.u32_v);
        assert.equal(d.u64_v, BigInt(exp.u64_v as string));
        assert.equal(d.u128_v, BigInt(exp.u128_v as string));
        assert.equal(d.i8_v, exp.i8_v);
        assert.equal(d.i16_v, exp.i16_v);
        assert.equal(d.i32_v, exp.i32_v);
        assert.equal(d.i64_v, BigInt(exp.i64_v as string));
        assert.equal(d.i128_v, BigInt(exp.i128_v as string));
        assert.equal(d.flag, exp.flag);
        assertFloatMatches(d.f32_v as number, exp.f32_v, `${vec.name}.f32_v`);
        assertFloatMatches(d.f64_v as number, exp.f64_v, `${vec.name}.f64_v`);
        assert.equal(toHex(base58.decode(d.addr as string)), exp.addr_hex);
        assert.equal(toHex(d.raw4 as Uint8Array), exp.raw4_hex);
      } else if (vec.schema === 'text_list_opt') {
        assert.equal(d.text, exp.text);
        assert.equal(toHex(d.bytes as Uint8Array), exp.bytes_hex);
        assert.deepEqual(d.nums, exp.nums);
        assert.deepEqual(d.words, exp.words);
        assert.equal(d.opt_str, exp.opt_str);
        assert.equal(d.opt_u32, exp.opt_u32);
      } else if (vec.schema === 'maps') {
        const md = d as ReturnType<typeof MapsAccount.decode>;
        assert.deepEqual(md.m_u16, exp.m_u16);
        assert.deepEqual(md.m_i16, exp.m_i16);
        assert.deepEqual(
          md.m_i64.map(([k, v]) => [k.toString(), v]),
          exp.m_i64,
        );
        assert.deepEqual(md.m_bool, exp.m_bool);
        assert.deepEqual(
          md.m_raw.map(([k, v]) => [toHex(k), v]),
          exp.m_raw,
        );
        assert.deepEqual(
          md.m_addr.map(([k, v]) => [toHex(base58.decode(k)), v.toString()]),
          exp.m_addr,
        );
        if (md.m_raw.length > 0) {
          assert.equal(mapGet(md.m_raw, new Uint8Array([0, 1, 0]), b.bytes(3)), 22);
          assert.equal(mapGet(md.m_raw, new Uint8Array([9, 9, 9]), b.bytes(3)), undefined);
          assert.equal(mapGet(md.m_i64, -1n, b.i64()), 2);
          assert.equal(mapGet(md.m_bool, true, b.bool()), 't');
          assert.equal(mapGet(md.m_addr, md.m_addr[1]![0], b.address()), 66n);
        }
      } else {
        assert.deepEqual(d, exp, vec.name);
      }

      // Exact canonical round-trip check against [0..used_len)
      const reencoded = schema.encode(env.data as never);
      assert.deepEqual(reencoded, raw.subarray(0, vec.used_len), `${vec.name}: round-trip byte mismatch`);
    }
  });

  it('rejects every malformed Rust codec vector with exact (BlubberErrorCode, offset)', () => {
    assert.ok(VECTORS.invalid.length >= 30);
    for (const vec of VECTORS.invalid) {
      const raw = unhex(vec.bytes_hex);
      const schema = SCHEMAS[vec.schema]!;
      const res = schema.tryDecode(raw);
      assert.equal(res.ok, false, `${vec.name}: expected decode failure`);
      assert.equal(res.error.kind, vec.error_kind, `${vec.name}: error kind mismatch`);
      assert.equal(res.error.code, vec.error_code, `${vec.name}: error code mismatch`);
      assert.equal(res.error.offset, vec.offset, `${vec.name}: error offset mismatch`);
    }
  });

  it('decodes and round-trips crates/blubber/tests/fixtures/demo.hex (171 bytes)', () => {
    const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
    const RecordItem = b.struct({ name: b.str(), tags: b.list(b.u32()) });
    const MyAccount = b.account('account:MyAccount', {
      authority: b.address(),
      counter: b.u64(),
      records: b.list(RecordItem),
      balances: b.map(b.address(), b.u64()),
      labels: b.map(b.u16(), b.str()),
      note: b.str(),
      attachment: b.byteList(),
      memo: b.option(b.str()),
      limits: Limits,
    }).assertContract({ discriminatorHex: '2ffd820243a58b8d', minAccountLen: 92 });

    const golden = unhex(DEMO_HEX);
    assert.equal(golden.length, 171);
    const env = MyAccount.decodeEnvelope(golden);
    assert.equal(env.usedLen, 167);
    assert.equal(env.storageLen, 171);
    assert.equal(env.spareLen, 4);
    assert.equal(toHex(base58.decode(env.data.authority)), '11'.repeat(32));
    assert.equal(env.data.counter, 1n);
    assert.deepEqual(env.data.records, [{ name: 'A', tags: [7, 9] }]);
    assert.equal(mapGet(env.data.balances, base58.encode(new Uint8Array(32).fill(0x22)), b.address()), 5n);
    assert.deepEqual(env.data.labels, [
      [1, 'x'],
      [256, ''],
    ]);
    assert.equal(env.data.note, 'ok');
    assert.deepEqual(env.data.attachment, new Uint8Array([0xaa, 0xbb]));
    assert.equal(env.data.memo, 'm');
    assert.deepEqual(env.data.limits, { enabled: true, limit: 2 });

    const reencoded = MyAccount.encode(env.data, { storageLen: 171 });
    assert.deepEqual(reencoded, golden);
    // Verify .slice() isolation on byteList and bytes: mutating golden must not mutate decoded bytes!
    const copy = golden.slice();
    const isolated = MyAccount.decode(copy);
    copy.fill(0xff);
    assert.deepEqual(isolated.attachment, new Uint8Array([0xaa, 0xbb]));
  });

  it('enforces schema construction guards, registry, errors, and JSON replacer', () => {
    // Nested nullable options rejected
    assert.throws(() => b.option(b.option(b.u8())), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => b.option(b.fixedOption(b.u8())), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => b.fixedOption(b.fixedOption(b.u8())), (e) => isBlubberError(e, 'InvalidSchema'));
    // Tagged options allow nesting cleanly
    const nestedVar = b.taggedOption(b.taggedOption(b.u8()));
    const encNone = encodeValue(nestedVar, { __option: 'None' });
    const encSomeNone = encodeValue(nestedVar, { __option: 'Some', value: { __option: 'None' } });
    assert.deepEqual(decodeValue(nestedVar, encNone), { __option: 'None' });
    assert.deepEqual(decodeValue(nestedVar, encSomeNone), { __option: 'Some', value: { __option: 'None' } });

    // Reserved __kind field rejected
    assert.throws(() => b.variant('Bad', 0, { __kind: b.u8() }), (e) => isBlubberError(e, 'InvalidSchema'));
    // Redundant padded: true on equal-width enum rejected
    assert.throws(
      () => b.fixedEnum([b.tuple('A', 0, b.u16()), b.tuple('B', 1, b.i16())], { padded: true }),
      (e) => isBlubberError(e, 'InvalidSchema'),
    );
    // Fixed enum > 128 bytes rejected
    assert.throws(() => b.fixedEnum([b.tuple('Big', 0, b.bytes(128))]), (e) => isBlubberError(e, 'InvalidSchema'));
    // Depth > 16 rejected
    let deep: ReturnType<typeof b.u8> | ReturnType<typeof b.list> = b.u8();
    for (let i = 0; i < 15; i++) deep = b.list(deep);
    assert.equal(deep.depth, 16);
    assert.throws(() => b.list(deep), (e) => isBlubberError(e, 'InvalidSchema'));

    // Lone UTF-16 surrogate rejected on encode
    assert.throws(() => encodeValue(b.str(), '\ud800'), (e) => isBlubberError(e, 'InvalidUtf8'));

    // Map auto-sort + strictKeyOrder + duplicate key rejection
    const mSchema = b.map(b.u16(), b.u8());
    const sorted = encodeValue(mSchema, new Map([[5, 1], [1, 2]]));
    assert.deepEqual(decodeValue(mSchema, sorted), [[1, 2], [5, 1]]);
    assert.throws(
      () => encodeValue(mSchema, [[5, 1], [1, 2]], { strictKeyOrder: true }),
      (e) => isBlubberError(e, 'UnsortedKeys'),
    );
    assert.throws(
      () => encodeValue(mSchema, [[1, 1], [1, 2]]),
      (e) => isBlubberError(e, 'DuplicateKey'),
    );

    // Registry dispatch & duplicate discriminator check
    const reg = b.registry([ScalarsAccount, TextListOptAccount, MapsAccount, EnumsFixedOptAccount] as const);
    const sample = unhex(VECTORS.valid[0]!.bytes_hex);
    assert.equal(reg.identify(sample), 'vec:scalars');
    const dec = reg.decode(sample);
    assert.equal(dec.namespace, 'vec:scalars');
    assert.equal(reg.identify(new Uint8Array(8)), null);
    assert.equal(reg.tryDecode(new Uint8Array(8)).ok, false);
    assert.throws(
      () => b.registry([ScalarsAccount, ScalarsAccount] as const),
      (e) => isBlubberError(e, 'InvalidSchema'),
    );

    // Error code lookup 0xB101..0xB122
    assert.equal(errorKindFromCustomCode(BlubberErrorCode.Truncated), 'Truncated');
    assert.equal(errorKindFromCustomCode(BlubberErrorCode.InvalidPadding), 'InvalidPadding');
    assert.equal(errorKindFromCustomCode(BlubberErrorCode.DuplicateIndex), 'DuplicateIndex');
    assert.equal(errorKindFromCustomCode(0xb100), null);
    assert.equal(errorKindFromCustomCode(0xb123), null);
    assert.ok(new BlubberError('InvalidPadding', 5) instanceof Error);

    // JSON replacer
    const json = JSON.stringify({ n: 42n, raw: new Uint8Array([0x0a, 0xff]) }, blubberJsonReplacer);
    assert.equal(json, '{"n":"42","raw":"0aff"}');
  });
});
