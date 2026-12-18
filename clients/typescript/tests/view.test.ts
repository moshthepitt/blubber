import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { b, BlubberErrorCode, decodeValue, encodeValue, encodeWireDescriptor, isBlubberError } from 'blubber-client';
import { tryViewAccount, viewAccount, viewValue } from 'blubber-client/view';
import {
  fetchAllBlubberFixedPrefixes,
  fetchBlubberAccountView,
  fetchMaybeBlubberAccountView,
  viewBlubberAccount,
} from 'blubber-client/kit';

const ADDR_A = '11111111111111111111111111111111';
const ADDR_B = 'TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA';
const ADDR_C = 'SysvarRent111111111111111111111111111111111';

describe('blubber-client/view zero-copy views and kit helpers', () => {
  it('lazily reads fixed fields, nested structs, lists, typedArrays, and O(log n) map entries', () => {
    const Order = b.struct({ price: b.u64(), qty: b.u64(), side: b.bool() });
    const Book = b.account('view:book', {
      seq: b.u64(),
      authority: b.address(),
      tag: b.bytes(4),
      prices: b.list(b.u64()),
      memo: b.str(),
      raw: b.byteList(),
      bids: b.map(b.u64(), Order),
      notes: b.map(b.address(), b.str()),
      signed: b.map(b.i64(), b.u32()),
    });

    const bids = new Map<bigint, { price: bigint; qty: bigint; side: boolean }>();
    for (let i = 1n; i <= 250n; i++) {
      bids.set(i * 10n, { price: i * 10n, qty: i * 3n, side: i % 2n === 0n });
    }
    const payload = {
      seq: 99n,
      authority: ADDR_B,
      tag: new Uint8Array([1, 2, 3, 4]),
      prices: [100n, 200n, 300n, 400n],
      memo: 'hello view 🦀',
      raw: new Uint8Array([9, 8, 7]),
      bids,
      notes: [
        [ADDR_A, 'system'],
        [ADDR_B, 'token'],
        [ADDR_C, 'rent'],
      ] as const,
      signed: [
        [-500n, 1],
        [-1n, 2],
        [0n, 3],
        [42n, 4],
      ] as const,
    };

    const bytes = Book.encode(payload, { storageLen: 16384 });
    const view = viewAccount(Book, bytes);
    assert.equal(view.storageLen, 16384);
    assert.equal(view.usedLen + view.spareLen, 16384);
    assert.equal(view.get('seq'), 99n);
    assert.equal(view.get('authority'), ADDR_B);
    assert.deepEqual(view.get('tag'), new Uint8Array([1, 2, 3, 4]));
    assert.equal(view.get('memo'), 'hello view 🦀');
    assert.deepEqual(view.get('raw'), new Uint8Array([9, 8, 7]));

    // ListView + TypedArray (both aligned and unaligned byteOffset)
    const prices = view.get('prices');
    assert.equal(prices.len, 4);
    assert.equal(prices.get(2), 300n);
    assert.deepEqual([...prices], [100n, 200n, 300n, 400n]);
    const ta = prices.typedArray();
    assert.ok(ta instanceof BigUint64Array);
    assert.deepEqual([...ta], [100n, 200n, 300n, 400n]);

    // Unaligned buffer still works safely via fallback copy
    const shifted = new Uint8Array(bytes.length + 3);
    shifted.set(bytes, 3);
    const unalignedView = viewAccount(Book, shifted.subarray(3));
    assert.deepEqual([...unalignedView.get('prices').typedArray()], [100n, 200n, 300n, 400n]);

    // MapView<u64, Struct> O(log n) binary search
    const bidView = view.get('bids');
    assert.equal(bidView.len, 250);
    assert.equal(bidView.has(1250n), true);
    assert.equal(bidView.has(1255n), false);
    const hit = bidView.get(1250n);
    assert.ok(hit);
    assert.equal(hit.get('price'), 1250n);
    assert.equal(hit.get('qty'), 375n);
    assert.equal(hit.get('side'), false);
    assert.deepEqual(hit.toObject(), { price: 1250n, qty: 375n, side: false });
    assert.equal(bidView.get(0n), undefined);
    assert.equal(bidView.first()?.[0], 10n);
    assert.equal(bidView.last()?.[0], 2500n);
    assert.equal([...bidView.keys()].length, 250);

    // MapView<Address, Str>
    const notesView = view.get('notes');
    assert.equal(notesView.get(ADDR_A), 'system');
    assert.equal(notesView.get(ADDR_B), 'token');
    assert.equal(notesView.get(ADDR_C), 'rent');
    assert.equal(notesView.has('11111111111111111111111111111112'), false);

    // MapView<i64, u32> negative & positive signed key order
    const signedView = view.get('signed');
    assert.equal(signedView.get(-500n), 1);
    assert.equal(signedView.get(-1n), 2);
    assert.equal(signedView.get(0n), 3);
    assert.equal(signedView.get(42n), 4);
    assert.equal(signedView.get(-2n), undefined);
    assert.deepEqual(
      [...signedView],
      [
        [-500n, 1],
        [-1n, 2],
        [0n, 3],
        [42n, 4],
      ],
    );

    // Full materialization matches decode()
    assert.deepEqual(view.toObject(), Book.decode(bytes));
  });

  it('supports viewValue, tryViewAccount, and enforces exact Format 1 errors', () => {
    const Acct = b.account('view:err', {
      x: b.u32(),
      f: b.f64(),
      items: b.list(b.str()),
    });
    const good = Acct.encode({ x: 7, f: 1.5, items: ['a', 'bb'] });

    // tryViewAccount ok / err
    const okRes = tryViewAccount(Acct, good);
    assert.equal(okRes.ok, true);
    if (okRes.ok) {
      assert.equal(okRes.value.get('x'), 7);
      assert.equal(okRes.value.get('f'), 1.5);
      assert.equal(okRes.value.get('items').get(1), 'bb');
      assert.throws(() => okRes.value.get('items').get(2), (e) => isBlubberError(e, 'IndexOutOfBounds'));
      assert.throws(() => okRes.value.get('items').typedArray(), (e) => isBlubberError(e, 'InvalidSchema'));
    }

    // Discriminator error
    const badDisc = good.slice();
    badDisc[0] = badDisc[0]! ^ 0xff;
    const errRes = tryViewAccount(Acct, badDisc);
    assert.equal(errRes.ok, false);
    if (!errRes.ok) {
      assert.equal(errRes.error.kind, 'Discriminator');
      assert.equal(errRes.error.code, BlubberErrorCode.Discriminator);
      assert.equal(errRes.error.offset, 0);
    }

    // Truncated
    assert.throws(() => viewAccount(Acct, good.subarray(0, 8)), (e) => isBlubberError(e, 'Truncated'));

    // Standalone viewValue on map with u128 keys
    const mapSchema = b.map(b.u128(), b.u16());
    const mapBytes = b.account('tmp', { m: mapSchema }).encode({
      m: [
        [1n, 10],
        [(1n << 100n) + 7n, 20],
      ],
    });
    const mSlice = viewAccount(b.account('tmp', { m: mapSchema }), mapBytes).slice('m');
    const mv = viewValue(mapSchema, mSlice);
    assert.equal(mv.get(1n), 10);
    assert.equal(mv.get((1n << 100n) + 7n), 20);
    assert.equal(mv.get(2n), undefined);
  });

  it('supports kit viewBlubberAccount and chunked fetchAllBlubberFixedPrefixes', async () => {
    const Acct = b.account('view:kit', {
      id: b.u32(),
      note: b.str(),
    });
    const raw = Acct.encode({ id: 42, note: 'trail' });
    const prog = ADDR_B as never;

    const viewed = viewBlubberAccount(
      {
        address: ADDR_A as never,
        data: raw,
        executable: false,
        lamports: 1n as never,
        programAddress: prog,
        space: BigInt(raw.length),
      },
      Acct,
      { programAddress: prog },
    );
    assert.equal(viewed.data.get('id'), 42);
    assert.equal(viewed.data.get('note'), 'trail');
    assert.equal(viewed.blubber.usedLen, raw.length);

    // Chunked fetchAllBlubberFixedPrefixes with 105 addresses (verifies 100 + 5 batching and dataSlice)
    const calls: { count: number; dataSlice: unknown }[] = [];
    const prefixB64 = Buffer.from(raw.subarray(0, Acct.fixedPrefixLen)).toString('base64');
    const mockRpc = {
      getMultipleAccounts: (addrs: readonly string[], cfg: { dataSlice?: unknown }) => {
        calls.push({ count: addrs.length, dataSlice: cfg.dataSlice });
        return {
          send: async () => ({
            context: { slot: 1n },
            value: addrs.map((_, idx) =>
              idx === 1
                ? null
                : {
                    data: [prefixB64, 'base64'] as const,
                    executable: false,
                    lamports: 1n,
                    owner: ADDR_B,
                    space: BigInt(raw.length),
                  },
            ),
          }),
        };
      },
    };
    const addrs = Array.from({ length: 105 }, () => ADDR_A as never);
    const results = await fetchAllBlubberFixedPrefixes(mockRpc as never, addrs, Acct, { programAddress: prog });
    assert.equal(calls.length, 2);
    assert.deepEqual(
      calls.map((c) => c.count),
      [100, 5],
    );
    assert.deepEqual(calls[0]!.dataSlice, Acct.fixedPrefixDataSlice);
    assert.equal(results.length, 105);
    assert.equal(results[0]!.exists, true);
    if (results[0]!.exists) assert.equal(results[0]!.data.id, 42);
    assert.equal(results[1]!.exists, false);
  });

  it('enforces red-team Format 1 parity on bool map keys, maxDepth, offsets, and TypedArray types', () => {
    // 1. Corrupt bool map key (0x02) must throw InvalidBool @4 on get() and has().
    const boolMap = b.map(b.bool(), b.u32());
    const corruptBool = new Uint8Array([1, 0, 0, 0, 2, 42, 0, 0, 0]);
    const mv = viewValue(boolMap, corruptBool);
    assert.throws(
      () => mv.has(false),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBool && err.offset === 4,
    );
    assert.throws(
      () => mv.get(false),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBool && err.offset === 4,
    );

    // 2. viewAccount honors account-level maxDepth (> 8 and < 8).
    let nested: any = b.u8();
    let val: any = 7;
    for (let i = 0; i < 9; i++) {
      nested = b.struct({ x: nested });
      val = { x: val };
    }
    const DeepAcct = b.account('rt:deep', { root: nested }, { maxDepth: 12 });
    const deepBytes = DeepAcct.encode({ root: val });
    let cur: any = viewAccount(DeepAcct, deepBytes).get('root');
    for (let i = 0; i < 9; i++) cur = cur.get('x');
    assert.equal(cur, 7);

    // 3. Delegated decodeValue preserves absolute account byte offset (+12 header).
    const PadAcct = b.account('rt:pad', {
      x: b.u32(),
      opt: b.fixedOption(b.u32()),
    });
    const padBytes = PadAcct.encode({ x: 1, opt: null });
    padBytes[12 + 4 + 1] = 0x99; // corrupt zero padding at account byte 17
    const padView = viewAccount(PadAcct, padBytes);
    assert.throws(
      () => padView.get('opt'),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidPadding && err.offset === 17,
    );
    assert.throws(
      () => padView.toObject(),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidPadding && err.offset === 17,
    );

    // 4. ListView final-element boundary error offset & byteList u32 overflow / trailing offset parity.
    const badList = new Uint8Array([2, 0, 0, 0, 0xe7, 0x03, 0, 0, 0x61, 0x62]); // len=2, dir[0]=999
    assert.throws(
      () => viewValue(b.list(b.str()), badList).get(1),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBoundary && err.offset === 4,
    );
    const overflowByteList = new Uint8Array([0xff, 0xff, 0xff, 0xff]);
    assert.throws(
      () => viewValue(b.byteList(), overflowByteList),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.ArithmeticOverflow && err.offset === null,
    );
    const trailingByteList = new Uint8Array([2, 0, 0, 0, 1, 2, 99]);
    assert.throws(
      () => viewValue(b.byteList(), trailingByteList),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBoundary && err.offset === 6,
    );

    // 5. Compile-time TypedArray narrowing check (u128/i128 => never, u32 => Uint32Array).
    type AssertExact<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;
    type _U32 = AssertExact<ReturnType<ReturnType<typeof viewValue<ReturnType<typeof b.list<ReturnType<typeof b.u32>>>>>['typedArray']>, Uint32Array>;
    type _U128 = AssertExact<ReturnType<ReturnType<typeof viewValue<ReturnType<typeof b.list<ReturnType<typeof b.u128>>>>>['typedArray']>, never>;
    const _ok: [_U32, _U128] = [true, true];
    assert.deepEqual(_ok, [true, true]);

    // 6. Truncated directory error offsets match decodeValue parity for struct, list, and map.
    const TwoVarStruct = b.struct({ id: b.u32(), a: b.str(), b: b.str(), c: b.str() });
    const truncStruct = new Uint8Array(4 + 5); // fixed(4) + 1 complete dir word(4) + 1 byte of dir[1]
    assert.throws(
      () => viewValue(TwoVarStruct, truncStruct),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated && err.offset === 8,
    );
    const truncVarList = new Uint8Array([3, 0, 0, 0, 0, 0, 0, 0, 1]); // len=3 needs 2 dir words, dir[1] truncated at byte 8
    assert.throws(
      () => viewValue(b.list(b.str()), truncVarList),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated && err.offset === 8,
    );
    const truncVarMap = new Uint8Array([2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0]); // u16+u32 stride=6, entry 0 complete (4..10), entry 1 truncated at byte 10
    assert.throws(
      () => viewValue(b.map(b.u16(), b.str()), truncVarMap),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated && err.offset === 10,
    );

    // 7. Round 3 parity: reqLen trailing offset, ListView/MapView prev vs end offsets, and wire.ts DoS/depth fixes.
    assert.throws(
      () => viewValue(b.u32(), new Uint8Array(6)),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBoundary && err.offset === 4,
    );
    const descList = new Uint8Array([3, 0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 97, 98, 99, 100, 101, 102]);
    assert.throws(
      () => viewValue(b.list(b.str()), descList).get(1),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBoundary && err.offset === 8,
    );
    const badPrevList = new Uint8Array([3, 0, 0, 0, 100, 0, 0, 0, 200, 0, 0, 0, 97, 98, 99, 100, 101, 102]);
    assert.throws(
      () => viewValue(b.list(b.str()), badPrevList).get(1),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.InvalidBoundary && err.offset === 4,
    );
    // 4-byte huge count must reject Truncated without attempting a multi-GB allocation.
    assert.throws(
      () => decodeValue(b.list(b.str()), new Uint8Array([0xff, 0xff, 0xff, 0x3f])),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated,
    );
    // Option<u32> truncated Some at maxDepth: 1 reports Truncated @ 1 before DepthExceeded.
    assert.throws(
      () => decodeValue(b.option(b.u32()), new Uint8Array([1, 0, 0]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated && err.offset === 1,
    );
    // Map value DepthExceeded reports path [0, 1].
    assert.throws(
      () => decodeValue(b.map(b.u16(), b.u32()), encodeValue(b.map(b.u16(), b.u32()), [[1, 2]]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.DepthExceeded && err.path.length === 2 && err.path[0] === 0 && err.path[1] === 1,
    );
    // Round 4 regressions: bare { kind: 'byteList' } descriptor & fixed-field DepthExceeded path.
    assert.deepEqual(encodeWireDescriptor({ kind: 'byteList' }), encodeWireDescriptor(b.byteList()));
    assert.throws(
      () => decodeValue(b.struct({ flag: b.bool() }), new Uint8Array([1]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.DepthExceeded && err.path.length === 1 && err.path[0] === 'flag',
    );
    // Group A Bug 6: createMapView & createListView enforce eager DepthExceeded on non-empty containers at maxDepth: 1,
    // while empty containers succeed and structural errors still take precedence over depth.
    assert.equal(viewValue(b.map(b.u16(), b.u32()), encodeValue(b.map(b.u16(), b.u32()), []), { maxDepth: 1 }).len, 0);
    assert.equal(viewValue(b.map(b.u16(), b.str()), encodeValue(b.map(b.u16(), b.str()), []), { maxDepth: 1 }).len, 0);
    assert.equal(viewValue(b.list(b.str()), encodeValue(b.list(b.str()), []), { maxDepth: 1 }).len, 0);
    assert.throws(
      () => viewValue(b.map(b.u16(), b.u32()), encodeValue(b.map(b.u16(), b.u32()), [[1, 2]]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.DepthExceeded,
    );
    assert.throws(
      () => viewValue(b.map(b.u16(), b.str()), encodeValue(b.map(b.u16(), b.str()), [[1, 'a']]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.DepthExceeded,
    );
    assert.throws(
      () => viewValue(b.list(b.str()), encodeValue(b.list(b.str()), ['a']), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.DepthExceeded,
    );
    assert.throws(
      () => viewValue(b.map(b.u16(), b.u32()), new Uint8Array([1, 0, 0, 0, 0, 0]), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.Truncated,
    );
  });

  it('rejects excess usedLen in decodeFixedPrefix on all-fixed accounts and enforces eager struct DepthExceeded', () => {
    // 1. decodeFixedPrefix on an all-fixed account rejects usedLen > minAccountLen with UsedLength @ 8.
    const FixedAcct = b.account('fixed:prefix', {
      id: b.u64(),
      flag: b.bool(),
    });
    const exact = FixedAcct.encode({ id: 42n, flag: true }, { storageLen: 64 });
    assert.equal(FixedAcct.minAccountLen, 21);
    const okPrefix = FixedAcct.decodeFixedPrefix(exact.subarray(0, FixedAcct.fixedPrefixLen), { storageLen: 64 });
    assert.deepEqual(okPrefix.data, { id: 42n, flag: true });
    assert.equal(okPrefix.usedLen, FixedAcct.minAccountLen);
    assert.equal(okPrefix.spareLen, 64 - FixedAcct.minAccountLen);

    const inflated = exact.slice();
    new DataView(inflated.buffer, inflated.byteOffset).setUint32(8, FixedAcct.minAccountLen + 4, true);
    assert.throws(
      () => FixedAcct.decodeFixedPrefix(inflated),
      (err: unknown) => isBlubberError(err, 'UsedLength') && err.offset === 8,
    );
    assert.throws(
      () => FixedAcct.decodeFixedPrefix(inflated.subarray(0, FixedAcct.fixedPrefixLen), { storageLen: 64 }),
      (err: unknown) => isBlubberError(err, 'UsedLength') && err.offset === 8,
    );
    assert.throws(
      () => FixedAcct.decode(inflated),
      (err: unknown) => isBlubberError(err, 'UsedLength') && err.offset === 8,
    );
    assert.throws(
      () => FixedAcct.decodeEnvelope(inflated),
      (err: unknown) => isBlubberError(err, 'UsedLength') && err.offset === 8,
    );
    assert.throws(
      () => viewAccount(FixedAcct, inflated),
      (err: unknown) => isBlubberError(err, 'UsedLength') && err.offset === 8,
    );

    // 2. viewValue and viewAccount on non-empty structs throw DepthExceeded eagerly at maxDepth: 1.
    const SimpleStruct = b.struct({ a: b.u32(), s: b.str() });
    const structBytes = encodeValue(SimpleStruct, { a: 7, s: 'hi' });
    assert.throws(
      () => viewValue(SimpleStruct, structBytes, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded'),
    );
    assert.throws(
      () => viewAccount(FixedAcct, exact, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded'),
    );
    // Structural errors still take precedence over DepthExceeded on structs.
    assert.throws(
      () => viewValue(SimpleStruct, new Uint8Array(2), { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'Truncated') && err.offset === 0,
    );
  });

  it('enforces decodeValue/viewValue struct shape-before-leaves parity, viewAccount U32_MAX guard, var-only decodeFixedPrefix depth, and unconditional epoch validation', () => {
    const captureError = (fn: () => unknown): { kind: string; offset: number | null } => {
      try {
        fn();
      } catch (err) {
        assert.ok(isBlubberError(err), `expected BlubberError, got ${String(err)}`);
        return { kind: err.kind, offset: err.offset };
      }
      assert.fail('expected function to throw BlubberError');
    };

    // 1. decodeValue and viewValue must report identical (kind, offset) on struct shape errors before leaves.
    const VarStruct = b.struct({ flag: b.bool(), a: b.str(), b: b.str() });
    const FixedStruct = b.struct({ flag: b.bool() });
    const parityCases: readonly {
      label: string;
      schema: typeof VarStruct | typeof FixedStruct;
      bytes: Uint8Array;
      opts?: { maxDepth: number };
      expected: { kind: string; offset: number };
    }[] = [
      {
        label: 'truncated variable directory + corrupt bool',
        schema: VarStruct,
        bytes: new Uint8Array([0x02, 0x00]),
        expected: { kind: 'Truncated', offset: 1 },
      },
      {
        label: 'truncated variable directory at maxDepth: 1',
        schema: VarStruct,
        bytes: new Uint8Array([0x01, 0x00]),
        opts: { maxDepth: 1 },
        expected: { kind: 'Truncated', offset: 1 },
      },
      {
        label: 'trailing byte on fixed struct + corrupt bool',
        schema: FixedStruct,
        bytes: new Uint8Array([0x02, 0x99]),
        expected: { kind: 'InvalidBoundary', offset: 1 },
      },
      {
        label: 'corrupt directory end + corrupt bool',
        schema: VarStruct,
        bytes: new Uint8Array([0x02, 0xff, 0xff, 0xff, 0xff]),
        expected: { kind: 'InvalidBoundary', offset: 1 },
      },
    ];
    for (const tc of parityCases) {
      const decErr = captureError(() => decodeValue(tc.schema, tc.bytes, tc.opts));
      const viewErr = captureError(() => viewValue(tc.schema, tc.bytes, tc.opts));
      assert.deepEqual(decErr, tc.expected, `decodeValue mismatch on ${tc.label}`);
      assert.deepEqual(viewErr, tc.expected, `viewValue mismatch on ${tc.label}`);
      assert.deepEqual(decErr, viewErr, `decodeValue/viewValue parity mismatch on ${tc.label}`);
    }

    // 2. viewAccount rejects buffers exceeding U32_MAX without allocating 4 GiB.
    const SimpleAcct = b.account('guard:u32max', { id: b.u32() });
    const fakeHuge = new Uint8Array(16);
    Object.defineProperty(fakeHuge, 'length', { value: 0x1_0000_0000 });
    assert.throws(
      () => viewAccount(SimpleAcct, fakeHuge),
      (err: unknown) => isBlubberError(err, 'ArithmeticOverflow'),
    );

    // 3. decodeFixedPrefix on zero-fixed-field accounts throws DepthExceeded at maxDepth: 1.
    const VarOnly = b.account('guard:varonly', { note: b.str() });
    const varOnlyBytes = VarOnly.encode({ note: 'hello' });
    assert.throws(
      () => VarOnly.decodeFixedPrefix(varOnlyBytes, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded'),
    );

    // 4. b.account validates epoch unconditionally even when explicit discriminator is provided.
    const explicitDisc = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
    for (const badEpoch of [-1, 1.5, 0x1_0000_0000]) {
      assert.throws(
        () => b.account('guard:epoch', { id: b.u32() }, { epoch: badEpoch, discriminator: explicitDisc }),
        (err: unknown) => isBlubberError(err, 'ArithmeticOverflow'),
      );
    }
  });

  it('rejects __proto__ field names, preserves decodeFixedPrefix DepthExceeded path, and bounds map key domains in encodeWireDescriptor', () => {
    // 1. Reject '__proto__' field name in b.struct, b.account, and b.variant (single & multi-field).
    assert.throws(
      () => b.struct({ ['__proto__']: b.u64() }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
    assert.throws(
      () => b.account('bad:proto', { ['__proto__']: b.u64() }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
    assert.throws(
      () => b.variant('A', { ['__proto__']: b.u64() }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
    assert.throws(
      () => b.variant('A', { x: b.u8(), ['__proto__']: b.u64() }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );

    // 2. decodeFixedPrefix restores field path on DepthExceeded (matching decode), while zero-fixed-field accounts still throw DepthExceeded.
    const FixedAcct = b.account('guard:prefix-path', { id: b.u64(), flag: b.bool() });
    const exact = FixedAcct.encode({ id: 42n, flag: true });
    assert.throws(
      () => FixedAcct.decode(exact, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded') && err.path.length === 1 && err.path[0] === 'id',
    );
    assert.throws(
      () => FixedAcct.decodeFixedPrefix(exact, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded') && err.path.length === 1 && err.path[0] === 'id',
    );
    const VarOnly = b.account('guard:varonly-depth', { note: b.str() });
    const varBytes = VarOnly.encode({ note: 'hi' });
    assert.throws(
      () => VarOnly.decodeFixedPrefix(varBytes, { maxDepth: 1 }),
      (err: unknown) => isBlubberError(err, 'DepthExceeded'),
    );

    // 3. encodeWireDescriptor bounds map key domains to 1..=4 and rejects prototype property names.
    assert.throws(
      () => encodeWireDescriptor({ kind: 'map', key: { domain: 'str' as never, width: 4 }, value: { kind: 'bool' } }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
    assert.throws(
      () => encodeWireDescriptor({ kind: 'map', key: { domain: 'toString' as never, width: 4 }, value: { kind: 'bool' } }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
    assert.throws(
      () => encodeWireDescriptor({ kind: 'constructor' as never }),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );
  });

  it('fetches lazy zero-copy views via fetchBlubberAccountView and fetchMaybeBlubberAccountView', async () => {
    const Ledger = b.account('view:fetch-ledger', {
      seq: b.u64(),
      entries: b.map(b.u64(), b.str()),
    });
    const raw = Ledger.encode({ seq: 99n, entries: [[1n, 'a'], [2n, 'b']] });
    const b64 = Buffer.from(raw).toString('base64');
    const makeRpc = (value: unknown) => ({
      getAccountInfo: () => ({
        send: async () => ({ context: { slot: 1n }, value }),
      }),
    });

    const foundRpc = makeRpc({
      data: [b64, 'base64'],
      executable: false,
      lamports: 1_000_000n,
      owner: ADDR_B,
      space: BigInt(raw.length),
    });
    const prog = ADDR_B as never;
    const acct = await fetchBlubberAccountView(foundRpc as never, ADDR_A as never, Ledger, {
      programAddress: prog,
    });
    assert.equal(acct.data.get('seq'), 99n);
    assert.equal(acct.data.get('entries').get(2n), 'b');
    assert.equal(acct.blubber.usedLen, raw.length);

    const maybeFound = await fetchMaybeBlubberAccountView(foundRpc as never, ADDR_A as never, Ledger, {
      programAddress: prog,
    });
    assert.equal(maybeFound.exists, true);
    if (maybeFound.exists) {
      assert.equal(maybeFound.data.get('entries').get(1n), 'a');
    }

    const missingRpc = makeRpc(null);
    const missing = await fetchMaybeBlubberAccountView(missingRpc as never, ADDR_A as never, Ledger, {
      programAddress: prog,
    });
    assert.equal(missing.exists, false);
    await assert.rejects(() =>
      fetchBlubberAccountView(missingRpc as never, ADDR_A as never, Ledger, {
        programAddress: prog,
      }),
    );

    const wrongOwnerRpc = makeRpc({
      data: [b64, 'base64'],
      executable: false,
      lamports: 1_000_000n,
      owner: ADDR_C,
      space: BigInt(raw.length),
    });
    await assert.rejects(
      () => fetchBlubberAccountView(wrongOwnerRpc as never, ADDR_A as never, Ledger, { programAddress: prog }),
      (err: unknown) => isBlubberError(err, 'WrongOwner'),
    );
  });
});
