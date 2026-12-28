import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  b,
  BlubberError,
  BlubberErrorCode,
  decodeValue,
  encodeAccountInto,
  encodeValue,
  HEADER_LEN,
  errorKindFromCustomCode,
  FLAG_CLOSED,
  FLAG_CPI_LOCK,
  formatPath,
  isBlubberError,
  isNone,
  isSome,
  mapGet,
  mapHas,
  mapToJsMap,
  none,
  parseEnvelope,
  some,
  unwrapOption,
  WIRE_VERSION,
} from 'blubber-client';

const ADDR_A = '11111111111111111111111111111111';
const ADDR_B = 'TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA';
const ADDR_C = 'SysvarRent111111111111111111111111111111111';

function expectErr(fn: () => unknown, kind: keyof typeof BlubberErrorCode, offset?: number | null, path?: string): BlubberError {
  let caught: unknown;
  try { fn(); } catch (e) { caught = e; }
  assert.ok(isBlubberError(caught, kind), `expected BlubberError(${kind}), got ${String(caught)}`);
  assert.equal(caught.code, BlubberErrorCode[kind]);
  if (offset !== undefined) assert.equal(caught.offset, offset, `offset mismatch for ${kind}`);
  if (path !== undefined) assert.equal(formatPath(caught.path), path, `path mismatch for ${kind}`);
  return caught;
}

describe('Wire v2: ErrorKind table (1..=38) and 16-byte Envelope v2', () => {
  it('matches blubber_core::ErrorKind 1..=38 with retired 28..=29 gaps', () => {
    assert.equal(BlubberErrorCode.Truncated, 0xb101);
    assert.equal(BlubberErrorCode.Closed, 0xb11b);
    assert.equal(errorKindFromCustomCode(0xb11c), null);
    assert.equal(errorKindFromCustomCode(0xb11d), null);
    assert.equal(BlubberErrorCode.InvalidSchema, 0xb11e);
    assert.equal(BlubberErrorCode.UnsupportedVersion, 0xb123);
    assert.equal(BlubberErrorCode.InvalidFlags, 0xb124);
    assert.equal(BlubberErrorCode.CpiLocked, 0xb125);
    assert.equal(BlubberErrorCode.PageCapacity, 0xb126);
    assert.equal(errorKindFromCustomCode(0xb127), null);
    assert.equal(errorKindFromCustomCode(0xb100), null);
    for (const [k, code] of Object.entries(BlubberErrorCode)) {
      assert.equal(errorKindFromCustomCode(code), k);
      const e = new BlubberError(code);
      assert.equal(e.kind, k);
      assert.equal(e.code, code);
    }
  });

  it('enforces exact 16-byte Envelope v2 check order, flags, tombstones, and editGen', () => {
    const FixedAcct = b.account('env:fixed', { x: b.u64() });
    const VarAcct = b.account('env:var', { x: b.u64(), note: b.str() });
    assert.equal(HEADER_LEN, 16);
    assert.equal(WIRE_VERSION, 2);
    assert.equal(FixedAcct.minAccountLen, 24);
    assert.equal(FixedAcct.fixedPrefixLen, 8);
    assert.deepEqual(FixedAcct.fixedPrefixDataSlice, { offset: 0, length: 24 });

    const frame = VarAcct.encode({ x: 42n, note: 'hi' }, { storageLen: 64, editGen: 0x1234 });
    assert.equal(frame.length, 64);
    assert.equal(frame[12], 2);
    assert.equal(frame[13], 0);
    assert.equal(frame[14]! | (frame[15]! << 8), 0x1234);

    const env = VarAcct.decodeEnvelope(frame);
    assert.deepEqual(env.data, { x: 42n, note: 'hi' });
    assert.equal(env.usedLen, 26);
    assert.equal(env.storageLen, 64);
    assert.equal(env.spareLen, 38);
    assert.equal(env.editGen, 0x1234);

    // Truncated (< 16 B)
    expectErr(() => VarAcct.decode(frame.subarray(0, 15)), 'Truncated', 0);

    // Tombstone [0xFF; 8] -> Closed @0
    const tomb = frame.slice();
    tomb.fill(0xff, 0, 8);
    expectErr(() => VarAcct.decode(tomb), 'Closed', 0);

    // Wrong discriminator -> Discriminator @0
    const badDisc = frame.slice();
    badDisc[0]! ^= 1;
    expectErr(() => VarAcct.decode(badDisc), 'Discriminator', 0);

    // Unsupported version -> UnsupportedVersion @12
    for (const badVer of [0, 1, 3, 255]) {
      const bad = frame.slice();
      bad[12] = badVer;
      expectErr(() => VarAcct.decode(bad), 'UnsupportedVersion', 12);
    }

    // Reserved flags -> InvalidFlags @13
    for (const badFlag of [0x04, 0x80, 0xff]) {
      const bad = frame.slice();
      bad[13] = badFlag;
      expectErr(() => VarAcct.decode(bad), 'InvalidFlags', 13);
    }

    // FLAG_CLOSED -> Closed @13 (takes priority over FLAG_CPI_LOCK)
    const closed = frame.slice();
    closed[13] = FLAG_CLOSED;
    expectErr(() => VarAcct.decode(closed), 'Closed', 13);
    closed[13] = FLAG_CLOSED | FLAG_CPI_LOCK;
    expectErr(() => VarAcct.decode(closed), 'Closed', 13);

    // FLAG_CPI_LOCK -> CpiLocked @13
    const locked = frame.slice();
    locked[13] = FLAG_CPI_LOCK;
    expectErr(() => VarAcct.decode(locked), 'CpiLocked', 13);

    // used_len < min, used_len > storageLen, fixed account used_len != min -> UsedLength @8
    const shortUsed = frame.slice();
    shortUsed[8] = 16; shortUsed[9] = 0; shortUsed[10] = 0; shortUsed[11] = 0;
    expectErr(() => VarAcct.decode(shortUsed), 'UsedLength', 8);

    const bigUsed = frame.slice();
    bigUsed[8] = 65; bigUsed[9] = 0; bigUsed[10] = 0; bigUsed[11] = 0;
    expectErr(() => VarAcct.decode(bigUsed), 'UsedLength', 8);

    const fixedFrame = FixedAcct.encode({ x: 7n }, { storageLen: 32 });
    assert.deepEqual(FixedAcct.decode(fixedFrame), { x: 7n });
    fixedFrame[8] = 25;
    expectErr(() => FixedAcct.decode(fixedFrame), 'UsedLength', 8);

    // Reject [0;8] & [0xFF;8] custom discriminators
    expectErr(() => b.account('env:zero', { x: b.u8() }, { discriminator: new Uint8Array(8) }), 'InvalidSchema');
    expectErr(() => b.account('env:ff', { x: b.u8() }, { discriminator: new Uint8Array(8).fill(0xff) }), 'InvalidSchema');
    expectErr(() => parseEnvelope(frame, new Uint8Array(8), 16, false), 'InvalidSchema');
    expectErr(() => VarAcct.encode({ x: 1n, note: '' }, { editGen: 0x10000 }), 'ArithmeticOverflow');
  });
});

describe('Wire v2: Primitives, Arrays, Newtypes, Options, Structs, and Enums', () => {
  it('roundtrips all integer widths, bool, canonical NaN floats, address, str, and UTF-8 error offsets', () => {
    const Prim = b.struct({
      u8: b.u8(), u16: b.u16(), u32: b.u32(), u64: b.u64(), u128: b.u128(),
      i8: b.i8(), i16: b.i16(), i32: b.i32(), i64: b.i64(), i128: b.i128(),
      flag: b.bool(), f32: b.f32(), f64: b.f64(), addr: b.address(), text: b.str(),
    });
    const val = {
      u8: 255, u16: 65535, u32: 0xffff_ffff, u64: (1n << 64n) - 1n, u128: (1n << 128n) - 1n,
      i8: -128, i16: -32768, i32: -2147483648, i64: -(1n << 63n), i128: -(1n << 127n),
      flag: true, f32: Number.NaN, f64: -0, addr: ADDR_B, text: 'hello 🦀 世界',
    };
    const enc = encodeValue(Prim, val);
    const dec = decodeValue(Prim, enc);
    assert.equal(Number.isNaN(dec.f32), true);
    assert.equal(Object.is(dec.f64, -0), true);
    assert.equal(dec.u128, val.u128);
    assert.equal(dec.i128, val.i128);
    assert.equal(dec.addr, ADDR_B);
    assert.equal(dec.text, val.text);

    // Canonical NaN check for f32 and f64
    const nan32 = encodeValue(b.f32(), Number.NaN);
    assert.deepEqual(nan32, new Uint8Array([0x00, 0x00, 0xc0, 0x7f]));
    expectErr(() => decodeValue(b.f32(), new Uint8Array([0x01, 0x00, 0xc0, 0x7f])), 'InvalidFloat', 0);

    const nan64 = encodeValue(b.f64(), Number.NaN);
    assert.deepEqual(nan64, new Uint8Array([0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f]));
    expectErr(() => decodeValue(b.f64(), new Uint8Array([0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf8, 0x7f])), 'InvalidFloat', 0);

    // Invalid bool & UTF-8 exact offsets
    expectErr(() => decodeValue(b.bool(), new Uint8Array([2])), 'InvalidBool', 0);
    expectErr(() => decodeValue(b.str(), new Uint8Array([0x41, 0xc3, 0xa9, 0x80])), 'InvalidUtf8', 3);
    expectErr(() => decodeValue(b.str(), new Uint8Array([0xe0, 0xa0])), 'InvalidUtf8', 0);
    expectErr(() => decodeValue(b.str(), new Uint8Array([0x41, 0xed, 0xa0, 0x80])), 'InvalidUtf8', 1);
    expectErr(() => decodeValue(b.str(), new Uint8Array([0xc0, 0xaf])), 'InvalidUtf8', 0);
  });

  it('supports recursive b.array, b.newtype, options, and variable/equalFixed/paddedFixed enums', () => {
    const OrderId = b.newtype('OrderId', b.u64(), 1);
    const Matrix = b.array(b.array(b.u16(), 2), 3);
    const Bytes4 = b.array(b.u8(), 4);
    const VarEnum = b.enum([
      b.unit('Idle', 0),
      b.tuple('Count', 2, b.u32()),
      b.tuple('Pair', 5, b.u16(), b.str()),
      b.variant('Filled', 9, { qty: b.u64(), memo: b.str() }),
    ]);
    const EqEnum = b.fixedEnum([b.tuple('A', 0, b.u32()), b.tuple('B', 1, b.f32())]);
    const PadEnum = b.fixedEnum([b.unit('None', 0), b.tuple('Small', 1, b.u8()), b.tuple('Big', 2, b.u64())], { padded: true });

    const S = b.struct({
      oid: OrderId,
      mat: Matrix,
      raw4: Bytes4,
      optNull: b.option(b.str()),
      optTag: b.taggedOption(b.option(b.u16())),
      optFix: b.fixedOption(b.u32()),
      eq: EqEnum,
      pad: PadEnum,
      ve: VarEnum,
    });

    const input = {
      oid: 99n,
      mat: [[1, 2], [3, 4], [5, 6]],
      raw4: new Uint8Array([10, 20, 30, 40]),
      optNull: null,
      optTag: some(77),
      optFix: null,
      eq: { __kind: 'A' as const, value: 123 },
      pad: { __kind: 'Small' as const, value: 9 },
      ve: { __kind: 'Filled' as const, qty: 500n, memo: 'done' },
    };
    const bytes = encodeValue(S, input);
    const out = decodeValue(S, bytes);
    assert.equal(out.oid, 99n);
    assert.deepEqual(out.mat, [[1, 2], [3, 4], [5, 6]]);
    assert.deepEqual(out.raw4, [10, 20, 30, 40]);
    assert.equal(out.optNull, null);
    assert.equal(isSome(out.optTag) && unwrapOption(out.optTag), 77);
    assert.equal(isNone(none()), true);
    assert.deepEqual(out.ve, { __kind: 'Filled', qty: 500n, memo: 'done' });

    // Non-zero padding in fixedOption & paddedFixed enum -> InvalidPadding
    const badOpt = encodeValue(b.fixedOption(b.u32()), null);
    badOpt[3] = 1;
    expectErr(() => decodeValue(b.fixedOption(b.u32()), badOpt), 'InvalidPadding', 3);

    const badPad = encodeValue(PadEnum, { __kind: 'Small', value: 5 });
    badPad[8] = 0xaa;
    expectErr(() => decodeValue(PadEnum, badPad), 'InvalidPadding', 8);

    // Constrained array element error rebases offset & path
    const BoolArr = b.array(b.bool(), 3);
    expectErr(() => decodeValue(BoolArr, new Uint8Array([1, 0, 2])), 'InvalidBool', 2, '$[2]');
  });
});

describe('Wire v2: ChunkedList<T, B> (empty, narrow/wide boundary, batched UTF-8)', () => {
  it('encodes/decodes empty, multi-chunk, exact 32,767/32,768 narrow/wide boundary, and rejects corrupt chunks', () => {
    const List = b.chunkedList(b.str(), 4);
    assert.deepEqual(encodeValue(List, []), new Uint8Array([0, 0, 0, 0]));
    assert.deepEqual(decodeValue(List, new Uint8Array([0, 0, 0, 0])), []);

    const items = ['alpha', '🦀beta', '', 'gamma', 'delta', '世界', 'zeta', 'eta', 'theta'];
    const encoded = encodeValue(List, items);
    assert.deepEqual(decodeValue(List, encoded), items);

    // Narrow limit boundary: 32,767 bytes -> wide=false (bit 15 == 0); 32,768 bytes -> wide=true (bit 15 == 1)
    const BigList = b.chunkedList(b.str(), 2);
    const sNarrow = ['a'.repeat(32767)];
    const bNarrow = encodeValue(BigList, sNarrow);
    // 8B header + 2B chunk hdr (n=1, wide=0) + 32767B payload
    assert.equal(bNarrow.length, 8 + 2 + 32767);
    assert.equal(bNarrow[8]! | (bNarrow[9]! << 8), 1);
    assert.deepEqual(decodeValue(BigList, bNarrow), sNarrow);

    // Flip wide bit on narrow chunk -> non-canonical InvalidBoundary
    const nonCanonWide = bNarrow.slice();
    nonCanonWide[9]! |= 0x80;
    expectErr(() => decodeValue(BigList, nonCanonWide), 'InvalidBoundary', 8);

    const sWide = ['a'.repeat(32760), 'b'.repeat(8)]; // total 32768 > 32767 -> wide=true
    const bWide = encodeValue(BigList, sWide);
    // 8B header + 2B chunk hdr (n=2, wide=1) + 4B inner end + 32768B payload
    assert.equal(bWide.length, 8 + 2 + 4 + 32768);
    assert.equal(bWide[8]! | (bWide[9]! << 8), 0x8002);
    assert.deepEqual(decodeValue(BigList, bWide), sWide);

    // Mid-codepoint split in ChunkedList<Str> must fail with InvalidUtf8 at exact split offset
    const split = encodeValue(BigList, ['🦀', 'a']); // 4B + 1B = 5B, inner end at offset 10..12 = 4
    split[10] = 2; // split inside 4-byte 🦀!
    expectErr(() => decodeValue(BigList, split), 'InvalidUtf8', 14);
  });
});

describe('Wire v2: FlatMap, FlatSet, PagedMap (Mode 0 & Mode 1 B+Tree), and PagedSet', () => {
  it('roundtrips FlatMap (fixed & var, signed key order), FlatSet, and mapGet/mapHas', () => {
    const M = b.flatMap(b.i16(), b.str());
    const enc = encodeValue(M, [[10, 'pos'], [-5, 'neg'], [0, 'zero']]);
    const dec = decodeValue(M, enc);
    assert.deepEqual(dec, [[-5, 'neg'], [0, 'zero'], [10, 'pos']]);
    assert.equal(mapGet(dec, -5, b.i16()), 'neg');
    assert.equal(mapHas(dec, 99, b.i16()), false);
    assert.equal(M.get(dec, 10), 'pos');
    assert.equal(M.has(dec, 0), true);
    assert.equal(mapToJsMap(dec).get(0), 'zero');

    expectErr(() => encodeValue(M, [[1, 'a'], [-1, 'b']], { strictKeyOrder: true }), 'UnsortedKeys');
    expectErr(() => encodeValue(M, [[1, 'a'], [1, 'b']]), 'DuplicateKey');

    const S = b.flatSet(b.address(), { as: 'set' });
    const sDec = decodeValue(S, encodeValue(S, [ADDR_C, ADDR_A, ADDR_B]));
    assert.ok(sDec instanceof Set);
    assert.equal(sDec.size, 3);
    assert.equal(sDec.has(ADDR_B as any), true);
  });

  it('roundtrips PagedMap Mode 0 inline and Mode 1 multi-level B+Tree (Str & fixed keys) and PagedSet', () => {
    // Mode 0 inline (small)
    const PM = b.pagedMap(b.str(), b.u32(), 64);
    const small = [['b', 2], ['a', 1]] as const;
    const encSmall = encodeValue(PM, small);
    assert.equal(encSmall[0], 0); // Mode 0 inline
    assert.deepEqual(decodeValue(PM, encSmall), [['a', 1], ['b', 2]]);

    // Mode 1 multi-level B+Tree (P=64, 60 string entries -> height >= 2!)
    const entries: [string, number][] = [];
    for (let i = 0; i < 60; i++) entries.push([`k${String(i).padStart(3, '0')}`, i * 10]);
    const encTree = encodeValue(PM, entries);
    assert.ok(encTree[0]! >= 2 && encTree[0]! <= 4, `expected height >= 2, got ${encTree[0]}`);
    assert.deepEqual(decodeValue(PM, encTree), entries);

    // PagedMap with Array & Newtype keys
    const KeyNt = b.newtype('Slot', b.array(b.u8(), 4), 2);
    const NtMap = b.pagedMap(KeyNt, b.str(), 64);
    const ntEntries: [number[], string][] = Array.from({ length: 20 }, (_, i) => [[0, 0, 0, i], `v${i}`]);
    assert.deepEqual(decodeValue(NtMap, encodeValue(NtMap, ntEntries)), ntEntries);

    // PagedSet Mode 0 + Mode 1
    const PS = b.pagedSet(b.str(), 64);
    const setVals = Array.from({ length: 30 }, (_, i) => `item-${String(i).padStart(2, '0')}`);
    const encSet = encodeValue(PS, setVals);
    assert.ok(encSet[0]! >= 1);
    assert.deepEqual(decodeValue(PS, encSet), setVals);

    // Corrupt PagedMap checks: reserved flag, count mismatch, broken leaf chain, non-zero PagedSet vlen, PageCapacity
    const badFlag = encTree.slice();
    badFlag[1] = 1;
    expectErr(() => decodeValue(PM, badFlag), 'InvalidFlags', 1);

    const badCount = encTree.slice();
    badCount[4] = 99;
    expectErr(() => decodeValue(PM, badCount), 'InvalidBoundary', 4);

    // Corrupt next_leaf of leaf 0 to point to itself -> broken chain
    const badChain = encTree.slice();
    badChain[16 + 8] = 0; badChain[16 + 9] = 0; badChain[16 + 10] = 0; badChain[16 + 11] = 0;
    expectErr(() => decodeValue(PM, badChain), 'InvalidBoundary');

    // Nonzero vlen in Mode 0 PagedSet -> InvalidBoundary
    const tinySet = encodeValue(PS, ['a']);
    const badSet = new Uint8Array(tinySet.length + 1);
    badSet.set(tinySet);
    badSet[8] = 1; // vlen = 1
    expectErr(() => decodeValue(PS, badSet), 'InvalidBoundary');

    // Single entry exceeding page capacity -> PageCapacity
    expectErr(() => encodeValue(PM, [['x'.repeat(60), 1]]), 'PageCapacity');
  });
});

describe('Wire v2: Atomic encodeInto, assertContract, memcmpFilters, decodeFixedPrefix, and Registry', () => {
  it('keeps target buffer 100% untouched when encodeAccountInto fails', () => {
    const Acct = b.account('atomic:acct', { id: b.u64(), note: b.str() });
    const target = new Uint8Array(40).fill(0xaa);
    const written = encodeAccountInto(Acct, { id: 7n, note: 'ok' }, target, 4);
    assert.equal(written, 4 + 16 + 8 + 2);
    assert.deepEqual(Acct.decode(target.subarray(4, written)), { id: 7n, note: 'ok' });

    // Capacity failure leaves target 100% untouched
    const canary = new Uint8Array(20).fill(0x55);
    expectErr(() => encodeAccountInto(Acct, { id: 7n, note: 'too long' }, canary, 0), 'Capacity', 0);
    assert.deepEqual(canary, new Uint8Array(20).fill(0x55));

    // Nested encoding error (unpaired UTF-16 surrogate) leaves target 100% untouched
    const canary2 = new Uint8Array(64).fill(0x77);
    expectErr(() => encodeAccountInto(Acct, { id: 7n, note: '\ud800' }, canary2, 0), 'InvalidUtf8');
    assert.deepEqual(canary2, new Uint8Array(64).fill(0x77));
  });

  it('supports assertContract, fieldOffset, coalesced memcmpFilters, decodeFixedPrefix, codec, and registry', () => {
    const A = b.account('reg:A', { a: b.u32(), b: b.u32(), owner: b.address(), tail: b.str() });
    const B = b.account('reg:B', { flag: b.bool() });
    A.assertContract({ discriminatorHex: A.discriminatorHex, minAccountLen: 56, fixedPrefixLen: 40 });
    expectErr(() => A.assertContract({ discriminatorHex: '00'.repeat(8) }), 'InvalidSchema');

    assert.equal(A.fieldOffset('a'), 16);
    assert.equal(A.fieldOffset('b'), 20);
    assert.equal(A.fieldOffset('owner'), 24);

    // Adjacent fixed fields a (16..20) and b (20..24) coalesce into a single memcmp filter
    const filters = A.memcmpFilters({ where: { b: 2, a: 1 } });
    assert.equal(filters.length, 2);
    assert.equal(filters[0]!.memcmp.offset, 0n);
    assert.equal(filters[1]!.memcmp.offset, 16n);

    const frame = A.encode({ a: 1, b: 2, owner: ADDR_A, tail: 'hello' }, { storageLen: 80, editGen: 3 });
    const pfx = A.decodeFixedPrefix(frame.subarray(0, A.fixedPrefixDataSlice.length), { storageLen: 80 });
    assert.deepEqual(pfx.data, { a: 1, b: 2, owner: ADDR_A });
    assert.equal(pfx.usedLen, 61);
    assert.equal(pfx.spareLen, 19);
    assert.equal(pfx.editGen, 3);

    // Codec read/write
    assert.deepEqual(A.codec.decode(frame), { a: 1, b: 2, owner: ADDR_A, tail: 'hello' });
    assert.equal(A.codec.getSizeFromValue({ a: 1, b: 2, owner: ADDR_A, tail: 'hello' }), 61);

    // Registry dispatch
    const Reg = b.registry([A, B]);
    assert.equal(Reg.identify(frame), 'reg:A');
    const regDec = Reg.decode(frame);
    assert.equal(regDec.namespace, 'reg:A');
    assert.equal(regDec.editGen, 3);

    const bFrame = B.encode({ flag: true });
    assert.equal(Reg.identify(bFrame), 'reg:B');
    const regB = Reg.tryDecode(bFrame);
    assert.equal(regB.ok, true);
  });
});
