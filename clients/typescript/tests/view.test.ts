import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  b,
  encodeValue,
  isBlubberError,
  viewAccount,
  viewAccountUnchecked,
  viewValue,
  viewValueUnchecked,
} from 'blubber-client';

const ADDR_A = '11111111111111111111111111111111';
const ADDR_B = 'TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA';

describe('Unified View Engine: checked-by-default viewAccount vs viewAccountUnchecked', () => {
  const Acct = b.account('view:book', {
    seq: b.u64(),
    owner: b.address(),
    prices: b.flatList(b.u64()),
    scores: b.flatList(b.f64()),
    notes: b.chunkedList(b.str(), 3),
    flat: b.flatMap(b.u32(), b.str()),
    paged: b.pagedMap(b.str(), b.u32(), 64),
    tags: b.pagedSet(b.str(), 64),
    memo: b.str(),
  });

  const sample = {
    seq: 123n,
    owner: ADDR_A,
    prices: [10n, 20n, 30n],
    scores: [1.5, -2.25, 0],
    notes: ['n0', 'n1', 'n2', 'n3', 'n4'],
    flat: [[1, 'one'], [2, 'two']] as const,
    paged: Array.from({ length: 40 }, (_, i) => [`k${String(i).padStart(2, '0')}`, i] as const),
    tags: Array.from({ length: 20 }, (_, i) => `t${String(i).padStart(2, '0')}`),
    memo: 'clean',
  };

  it('validates everything eagerly in viewAccount and exposes lazy StructView/ListView/MapView/SetView', () => {
    const raw = Acct.encode(sample, { storageLen: 4096, editGen: 9 });
    const v = viewAccount(Acct, raw);
    assert.equal(v.usedLen, raw.length - v.spareLen);
    assert.equal(v.storageLen, 4096);
    assert.equal(v.editGen, 9);

    // Private buffer snapshot: mutating raw after opening view must not affect view
    raw.fill(0);
    assert.equal(v.get('seq'), 123n);
    assert.equal(v.get('owner'), ADDR_A);
    assert.equal(v.get('memo'), 'clean');

    // FlatList view + typedArray
    const prices = v.get('prices');
    assert.equal(prices.len, 3);
    assert.equal(prices.get(1), 20n);
    assert.deepEqual([...prices], [10n, 20n, 30n]);
    assert.deepEqual([...prices.typedArray()], [10n, 20n, 30n]);
    assert.throws(() => prices.get(3), (e) => isBlubberError(e, 'IndexOutOfBounds'));

    const scores = v.get('scores');
    assert.deepEqual([...scores.typedArray()], [1.5, -2.25, 0]);

    // ChunkedList view
    const notes = v.get('notes');
    assert.equal(notes.len, 5);
    assert.equal(notes.get(0), 'n0');
    assert.equal(notes.get(3), 'n3');
    assert.equal(notes.get(4), 'n4');
    assert.deepEqual([...notes], ['n0', 'n1', 'n2', 'n3', 'n4']);
    assert.throws(() => notes.typedArray(), (e) => isBlubberError(e, 'InvalidSchema'));

    // FlatMap & PagedMap O(log n) lookup
    const flat = v.get('flat');
    assert.equal(flat.len, 2);
    assert.equal(flat.get(2), 'two');
    assert.equal(flat.has(99), false);

    const paged = v.get('paged');
    assert.equal(paged.len, 40);
    assert.equal(paged.get('k00'), 0);
    assert.equal(paged.get('k25'), 25);
    assert.equal(paged.get('k39'), 39);
    assert.equal(paged.get('missing'), undefined);
    assert.equal(paged.has('k17'), true);
    assert.equal([...paged.keys()].length, 40);

    // PagedSet view
    const tags = v.get('tags');
    assert.equal(tags.len, 20);
    assert.equal(tags.has('t10'), true);
    assert.equal(tags.has('nope'), false);
    assert.equal(tags.toArray().length, 20);

    assert.deepEqual(v.toObject(), Acct.decode(Acct.encode(sample)));
  });

  it('viewAccount rejects corrupt trailing unaccessed field immediately; viewAccountUnchecked defers until touched or .validate()', () => {
    const Simple = b.account('view:corrupt', { id: b.u64(), good: b.str(), bad: b.str() });
    const bytes = Simple.encode({ id: 5n, good: 'hello', bad: 'world' });
    // Corrupt the last byte of `bad` (invalid UTF-8 0xFF)
    bytes[bytes.length - 1] = 0xff;

    // Checked-by-default rejects immediately!
    assert.throws(() => viewAccount(Simple, bytes), (e) => isBlubberError(e, 'InvalidUtf8'));
    assert.throws(() => Simple.view(bytes), (e) => isBlubberError(e, 'InvalidUtf8'));

    // Unchecked opens O(1) after checking 16B envelope, reads valid siblings, throws on corrupt sibling or .validate()
    const u = viewAccountUnchecked(Simple, bytes);
    assert.equal(u.get('id'), 5n);
    assert.equal(u.get('good'), 'hello');
    assert.throws(() => u.get('bad'), (e) => isBlubberError(e, 'InvalidUtf8'));
    assert.throws(() => u.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));

    // Standalone viewValue vs viewValueUnchecked
    const S = b.struct({ a: b.u32(), bad: b.str() });
    const sb = encodeValue(S, { a: 7, bad: 'ok' });
    sb[sb.length - 1] = 0xff;
    assert.throws(() => viewValue(S, sb), (e) => isBlubberError(e, 'InvalidUtf8'));
    const sv = viewValueUnchecked(S, sb);
    assert.equal(sv.get('a'), 7);
    assert.throws(() => sv.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));
  });

  it('rejects non-canonical NaN in Float32Array/Float64Array typedArray() and unsupported element types', () => {
    const F32List = b.flatList(b.f32());
    const bad = encodeValue(F32List, [Number.NaN]);
    bad[4] = 1; // non-canonical NaN
    const uv = viewValueUnchecked(F32List, bad);
    assert.throws(() => uv.typedArray(), (e) => isBlubberError(e, 'InvalidFloat'));

    const BoolList = b.flatList(b.bool());
    const bv = viewValue(BoolList, encodeValue(BoolList, [true, false]));
    assert.throws(() => (bv as any).typedArray(), (e) => isBlubberError(e, 'InvalidSchema'));

    // FlatSet view
    const FS = b.flatSet(b.address());
    const fsv = viewValue(FS, encodeValue(FS, [ADDR_A, ADDR_B]));
    assert.equal(fsv.has(ADDR_B), true);
    assert.equal(fsv.len, 2);
  });
});
