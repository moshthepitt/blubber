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

describe('Wire v2: Compacted ErrorKind table (1..=33, 0xB101..=0xB121) and 16-byte Envelope v2', () => {
  it('matches blubber_core::ErrorKind 1..=33 contiguously with zero gaps', () => {
    assert.equal(Object.keys(BlubberErrorCode).length, 33);
    assert.equal(BlubberErrorCode.Truncated, 0xb101);
    assert.equal(BlubberErrorCode.MissingKey, 0xb10c);
    assert.equal(BlubberErrorCode.Utf8Boundary, 0xb10d);
    assert.equal(BlubberErrorCode.Capacity, 0xb10e);
    assert.equal(BlubberErrorCode.DepthExceeded, 0xb10f);
    assert.equal(BlubberErrorCode.Closed, 0xb119);
    assert.equal(BlubberErrorCode.InvalidSchema, 0xb11a);
    assert.equal(BlubberErrorCode.WrongVariant, 0xb11b);
    assert.equal(BlubberErrorCode.InvalidFloat, 0xb11c);
    assert.equal(BlubberErrorCode.InvalidPadding, 0xb11d);
    assert.equal(BlubberErrorCode.DuplicateIndex, 0xb11e);
    assert.equal(BlubberErrorCode.UnsupportedVersion, 0xb11f);
    assert.equal(BlubberErrorCode.InvalidFlags, 0xb120);
    assert.equal(BlubberErrorCode.CpiLocked, 0xb121);
    assert.equal(errorKindFromCustomCode(0xb100), null);
    assert.equal(errorKindFromCustomCode(0xb122), null);
    for (let code = 0xb101; code <= 0xb121; code++) {
      const k = errorKindFromCustomCode(code);
      assert.ok(k, `expected ErrorKind for 0x${code.toString(16)}`);
      assert.equal(BlubberErrorCode[k], code);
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
      rawBytes: Bytes4,
      optNull: b.option(b.str()),
      optTag: b.option(b.option(b.u16()), { tagged: true }),
      optFix: b.fixedOption(b.u32()),
      eq: EqEnum,
      pad: PadEnum,
      ve: VarEnum,
    });

    const input = {
      oid: 99n,
      mat: [[1, 2], [3, 4], [5, 6]],
      rawBytes: new Uint8Array([10, 20, 30, 40]),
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
    assert.deepEqual(out.rawBytes, [10, 20, 30, 40]);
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

describe('Wire v2: Unified List<T> (flat packed for fixed T, chunked B = 32 for variable T)', () => {
  it('encodes/decodes flat fixed lists, multi-chunk B = 32 variable lists, 32,767/32,768 wide boundary, and rejects corrupt chunks', () => {
    const U8List = b.list(b.u8());
    const u8Bytes = encodeValue(U8List, new Uint8Array([1, 2, 3]));
    assert.deepEqual(u8Bytes, new Uint8Array([3, 0, 0, 0, 1, 2, 3]));
    assert.deepEqual(decodeValue(U8List, u8Bytes), [1, 2, 3]);

    const StrList = b.list(b.str());
    assert.deepEqual(encodeValue(StrList, []), new Uint8Array([0, 0, 0, 0]));
    assert.deepEqual(decodeValue(StrList, new Uint8Array([0, 0, 0, 0])), []);

    // > 32 items exercises multi-chunk B = 32 outer directory
    const items = Array.from({ length: 70 }, (_, i) => (i % 5 === 0 ? `🦀-${i}` : i % 7 === 0 ? '' : `item-${i}-世界`));
    const encoded = encodeValue(StrList, items);
    assert.equal(encoded[4]! | (encoded[5]! << 8), 3); // ceil(70 / 32) == 3 chunks
    assert.deepEqual(decodeValue(StrList, encoded), items);

    // Narrow limit boundary: 32,767 bytes -> wide=false (bit 15 == 0); 32,768 bytes -> wide=true (bit 15 == 1)
    const sNarrow = ['a'.repeat(32767)];
    const bNarrow = encodeValue(StrList, sNarrow);
    assert.equal(bNarrow.length, 8 + 2 + 32767);
    assert.equal(bNarrow[8]! | (bNarrow[9]! << 8), 1);
    assert.deepEqual(decodeValue(StrList, bNarrow), sNarrow);

    // Flip wide bit on narrow chunk -> non-canonical InvalidBoundary
    const nonCanonWide = bNarrow.slice();
    nonCanonWide[9]! |= 0x80;
    expectErr(() => decodeValue(StrList, nonCanonWide), 'InvalidBoundary', 8);

    const sWide = ['a'.repeat(32760), 'b'.repeat(8)]; // total 32768 > 32767 -> wide=true
    const bWide = encodeValue(StrList, sWide);
    assert.equal(bWide.length, 8 + 2 + 4 + 32768);
    assert.equal(bWide[8]! | (bWide[9]! << 8), 0x8002);
    assert.deepEqual(decodeValue(StrList, bWide), sWide);

    // Mid-codepoint split in List<Str> must fail with InvalidUtf8 at exact split offset
    const split = encodeValue(StrList, ['🦀', 'a']);
    split[10] = 2; // split inside 4-byte 🦀
    expectErr(() => decodeValue(StrList, split), 'InvalidUtf8', 14);
  });
});

describe('Wire v2: Unified Map<K, V> and Set<K> (flat packed + chunked B = 32 with 3 entry framings)', () => {
  it('roundtrips flat Map/Set, all 3 chunked Map framings, 1B/5B klen headers, and cross-chunk ordering checks', () => {
    // 1. Flat Map (Fixed K, Fixed V)
    const FlatM = b.map(b.u32(), b.u64());
    const flatEnc = encodeValue(FlatM, [[10, 100n], [2, 20n]]);
    assert.equal(flatEnc.length, 4 + 2 * 12);
    assert.deepEqual(decodeValue(FlatM, flatEnc), [[2, 20n], [10, 100n]]);

    // 2. Chunked Map: Fixed K (signed i16) + Var V (Str)
    const FixKVarV = b.map(b.i16(), b.str());
    const fixedKeyEnc = encodeValue(FixKVarV, [[10, 'pos'], [-5, 'neg'], [0, 'zero']]);
    const fixedKeyDec = decodeValue(FixKVarV, fixedKeyEnc);
    assert.deepEqual(fixedKeyDec, [[-5, 'neg'], [0, 'zero'], [10, 'pos']]);
    assert.equal(mapGet(fixedKeyDec, -5, b.i16()), 'neg');
    assert.equal(mapHas(fixedKeyDec, 99, b.i16()), false);
    assert.equal(FixKVarV.get(fixedKeyDec, 10), 'pos');
    assert.equal(FixKVarV.has(fixedKeyDec, 0), true);
    assert.equal(mapToJsMap(fixedKeyDec).get(0), 'zero');

    expectErr(() => encodeValue(FixKVarV, [[1, 'a'], [-1, 'b']], { strictKeyOrder: true }), 'UnsortedKeys');
    expectErr(() => encodeValue(FixKVarV, [[1, 'a'], [1, 'b']]), 'DuplicateKey');

    // 3. Chunked Map: Var K (Str) + Fixed V (u32), multi-chunk (> 32 items)
    const VarKFixV = b.map(b.str(), b.u32());
    const varKeyEntries: [string, number][] = Array.from({ length: 70 }, (_, i) => [`k${String(i).padStart(3, '0')}`, i * 10]);
    const varKeyEnc = encodeValue(VarKFixV, varKeyEntries);
    assert.equal(varKeyEnc[4]! | (varKeyEnc[5]! << 8), 3); // 3 chunks
    assert.deepEqual(decodeValue(VarKFixV, varKeyEnc), varKeyEntries);

    // 4. Chunked Map: Var K (Str) + Var V (Str) with 1-byte (<=254) and 5-byte (>=255) klen headers
    const VarKVarV = b.map(b.str(), b.str());
    const k254 = 'a'.repeat(254);
    const k255 = 'b'.repeat(255);
    const k300 = 'c'.repeat(300);
    const varVarEnc = encodeValue(VarKVarV, [[k300, 'v300'], [k254, 'v254'], [k255, 'v255'], ['', 'empty']]);
    assert.deepEqual(decodeValue(VarKVarV, varVarEnc), [['', 'empty'], [k254, 'v254'], [k255, 'v255'], [k300, 'v300']]);

    // Reject non-canonical 5-byte klen header (0xFF with klen < 255) -> InvalidBoundary
    const nonCanon = encodeValue(VarKVarV, [['k', '12345']]);
    // 8B outer + 2B chunk hdr -> item 0 at offset 10: [1, 'k', '1', '2', '3', '4', '5']
    nonCanon.set([0xff, 1, 0, 0, 0, 0x6b, 0x31], 10);
    expectErr(() => decodeValue(VarKVarV, nonCanon), 'InvalidBoundary', 10);

    // Reject cross-chunk unsorted key (last key of chunk 0 >= first key of chunk 1)!
    const crossChunkEntries: [string, number][] = Array.from({ length: 34 }, (_, i) => [`k${String(i).padStart(2, '0')}`, i]);
    const crossBuf = encodeValue(VarKFixV, crossChunkEntries);
    // Find chunk 1 first item key ("k32") and replace with "k31" (duplicate across chunk boundary) or "k30" (unsorted across boundary)
    const k32Off = Buffer.from(crossBuf).indexOf(Buffer.from('k32'));
    assert.ok(k32Off > 0);
    const dupCross = crossBuf.slice();
    dupCross[k32Off + 2] = '1'.charCodeAt(0); // "k31" == last key of chunk 0
    expectErr(() => decodeValue(VarKFixV, dupCross), 'DuplicateKey', k32Off);
    const unsortCross = crossBuf.slice();
    unsortCross[k32Off + 2] = '0'.charCodeAt(0); // "k30" < "k31"
    expectErr(() => decodeValue(VarKFixV, unsortCross), 'UnsortedKeys', k32Off);

    // 5. Flat Set (Address) and Chunked Set (Str, byte-identical to List<Str>!)
    const FlatS = b.set(b.address(), { as: 'set' });
    const sDec = decodeValue(FlatS, encodeValue(FlatS, [ADDR_C, ADDR_A, ADDR_B]));
    assert.ok(sDec instanceof Set);
    assert.equal(sDec.size, 3);
    assert.equal(sDec.has(ADDR_B as any), true);

    const StrS = b.set(b.str());
    const setVals = Array.from({ length: 40 }, (_, i) => `item-${String(i).padStart(2, '0')}`);
    const encSet = encodeValue(StrS, setVals);
    assert.deepEqual(encSet, encodeValue(b.list(b.str()), setVals)); // byte-identical to List<Str>!
    assert.deepEqual(decodeValue(StrS, encSet), setVals);

    // Cross-chunk duplicate in Set<Str>
    const s32Off = Buffer.from(encSet).indexOf(Buffer.from('item-32'));
    assert.ok(s32Off > 0);
    const dupSet = encSet.slice();
    dupSet[s32Off + 6] = '1'.charCodeAt(0); // "item-31" == last of chunk 0
    expectErr(() => decodeValue(StrS, dupSet), 'DuplicateKey', s32Off);

    // Map with Array & Newtype keys (Fixed K + Var V -> chunked!)
    const KeyNt = b.newtype('Slot', b.array(b.u8(), 4), 2);
    const NtMap = b.map(KeyNt, b.str());
    const ntEntries: [number[], string][] = Array.from({ length: 40 }, (_, i) => [[0, 0, 0, i], `v${i}`]);
    assert.deepEqual(decodeValue(NtMap, encodeValue(NtMap, ntEntries)), ntEntries);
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
    const badUtf8Canary = new Uint8Array(64).fill(0x77);
    expectErr(() => encodeAccountInto(Acct, { id: 7n, note: '\ud800' }, badUtf8Canary, 0), 'InvalidUtf8');
    assert.deepEqual(badUtf8Canary, new Uint8Array(64).fill(0x77));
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

describe('Wire v2 regressions: OOM guards, Rust↔TS parity, schema guards, and exact paths', () => {
  it('rejects malicious count = 0x7FFF_FFFF without OOM preallocation on fixed and variable lists', () => {
    const hugeCount = new Uint8Array([0xff, 0xff, 0xff, 0x7f, 0x01, 0x00, 0x00, 0x00]);
    const hugeCountOverflow = new Uint8Array([0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff, 0x3f]);
    expectErr(() => decodeValue(b.list(b.str()), hugeCount), 'InvalidBoundary', 4);
    expectErr(() => decodeValue(b.list(b.str()), hugeCountOverflow), 'ArithmeticOverflow', 4);
    expectErr(() => decodeValue(b.list(b.struct({ name: b.str() })), hugeCount), 'InvalidBoundary', 4);
    expectErr(() => decodeValue(b.list(b.u64()), hugeCount), 'ArithmeticOverflow');
    expectErr(() => decodeValue(b.list(b.u8()), hugeCount), 'Truncated', 4);
  });

  it('matches Rust InvalidBoundary on wide Map<Str, Str> klen = 0xFFFF_FFFE and Truncated on chunk dir > cl', () => {
    const VarKVarV = b.map(b.str(), b.str());
    const wideOverflow = encodeValue(VarKVarV, [['k', '12345']]);
    wideOverflow.set([0xff, 0xfe, 0xff, 0xff, 0xff, 0x6b, 0x31], 10);
    expectErr(() => decodeValue(VarKVarV, wideOverflow), 'InvalidBoundary', 10);

    // Chunk header declares n = 3 (dir = 2 + 2*2 = 6 bytes), but chunk length is only 4 bytes -> Truncated @8
    const shortChunk = new Uint8Array([3, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0]);
    expectErr(() => decodeValue(b.list(b.str()), shortChunk), 'Truncated', 8);
  });

  it('rejects untagged newtype-wrapped nested Option/FixedOption and duplicate wireNames', () => {
    const WrappedFixOpt = b.newtype('WrappedFixOpt', b.fixedOption(b.u8()));
    const DeepWrapped = b.newtype('DeepWrapped', WrappedFixOpt);
    expectErr(() => b.option(WrappedFixOpt), 'InvalidSchema');
    expectErr(() => b.fixedOption(WrappedFixOpt), 'InvalidSchema');
    expectErr(() => b.option(DeepWrapped), 'InvalidSchema');
    expectErr(() => b.fixedOption(DeepWrapped), 'InvalidSchema');

    const TaggedOpt = b.option(WrappedFixOpt, { tagged: true });
    assert.deepEqual(decodeValue(TaggedOpt, encodeValue(TaggedOpt, some(null))), some(null));
    assert.deepEqual(decodeValue(TaggedOpt, encodeValue(TaggedOpt, some(9))), some(9));
    assert.deepEqual(decodeValue(TaggedOpt, encodeValue(TaggedOpt, none())), none());

    const TaggedFixOpt = b.fixedOption(DeepWrapped, { tagged: true });
    assert.deepEqual(decodeValue(TaggedFixOpt, encodeValue(TaggedFixOpt, some(7))), some(7));

    // Duplicate wireNames in struct & enum
    expectErr(() => b.struct({ a: b.u8(), b: b.u8() }, { wireNames: { a: 'dup', b: 'dup' } }), 'InvalidSchema');
    expectErr(() => b.struct({ a: b.u8(), b: b.u8() }, { wireNames: { b: 'a' } }), 'InvalidSchema');
    expectErr(
      () => b.enum([b.unit('A', 0), b.unit('B', 1)], { wireNames: { A: 'same', B: 'same' } }),
      'InvalidSchema',
    );
    expectErr(
      () => b.enum([b.unit('A', 0), b.unit('B', 1)], { wireNames: { B: 'A' } }),
      'InvalidSchema',
    );
    // Object.prototype field/variant names with sibling wireNames + __proto__ enum variant rejection
    const ProtoStruct = b.struct({ constructor: b.u64(), toString: b.u32(), len: b.u32() }, { wireNames: { len: 'v2_len' } });
    assert.equal(ProtoStruct.wireNames.constructor, 'constructor');
    assert.equal(ProtoStruct.wireNames.toString, 'toString');
    assert.equal(ProtoStruct.wireNames.len, 'v2_len');
    const ProtoSafe = b.account('ProtoSafe', { constructor: b.u64(), toString: b.u32(), len: b.u32() }, { wireNames: { len: 'v2_len' } });
    assert.equal(ProtoSafe.discriminator.length, 8);
    const ProtoEnum = b.enum([b.unit('constructor', 0), b.unit('toString', 1), b.unit('Other', 2)], { wireNames: { Other: 'v2_other' } });
    assert.equal(ProtoEnum.variants[0]!.wireName, 'constructor');
    assert.equal(ProtoEnum.variants[1]!.wireName, 'toString');
    assert.equal(ProtoEnum.variants[2]!.wireName, 'v2_other');
    expectErr(() => b.enum([b.unit('__proto__', 0)]), 'InvalidSchema');
  });

  it('reports exact offending string index in decodeChunkedStrings error path', () => {
    const StrList = b.list(b.str());
    const buf = encodeValue(StrList, ['ok0', 'ok1', 'bad', 'ok3']);
    const badOff = Buffer.from(buf).indexOf(Buffer.from('bad'));
    assert.ok(badOff > 0);
    buf[badOff + 1] = 0xff;
    expectErr(() => decodeValue(StrList, buf), 'InvalidUtf8', badOff + 1, '$[2]');

    // Also across chunk boundary (index 34 inside chunk 1)
    const many = Array.from({ length: 36 }, (_, i) => `s${String(i).padStart(2, '0')}`);
    const manyBuf = encodeValue(StrList, many);
    const s34Off = Buffer.from(manyBuf).indexOf(Buffer.from('s34'));
    assert.ok(s34Off > 0);
    manyBuf[s34Off] = 0xff;
    expectErr(() => decodeValue(StrList, manyBuf), 'InvalidUtf8', s34Off, '$[34]');
  });
});
