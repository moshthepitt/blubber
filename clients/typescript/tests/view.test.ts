import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { b, BlubberErrorCode, decodeValue, encodeValue, encodeWireDescriptor, isBlubberError } from 'blubber-client';
import { tryViewAccount, viewAccount, viewValue } from 'blubber-client/view';
import { fetchAllBlubberFixedPrefixes, viewBlubberAccount } from 'blubber-client/kit';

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
      (err: unknown) => isBlubberError(err) && err.code === BlubberErrorCode.ArithmeticOverflow && err.offset === 0,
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
});
