import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  b,
  encodeValue,
  formatPath,
  isBlubberError,
  viewAccount,
  viewAccountVerified,
  viewValue,
  viewValueVerified,
} from 'blubber-client';

const ADDR_A = '11111111111111111111111111111111';
const ADDR_B = 'TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA';

describe('Unified View Engine: lazy-by-default viewAccount vs full-scan viewAccountVerified', () => {
  const Item = b.struct({ label: b.str(), qty: b.u32() });
  const Acct = b.account('view:book', {
    seq: b.u64(),
    owner: b.address(),
    prices: b.list(b.u64()),
    scores: b.list(b.f64()),
    notes: b.list(b.str()),
    u32Map: b.map(b.u32(), b.u64()),
    fixVarMap: b.map(b.u32(), b.str()),
    strFixMap: b.map(b.str(), b.u32()),
    strStructMap: b.map(b.str(), Item),
    addrSet: b.set(b.address()),
    strSet: b.set(b.str()),
    memo: b.str(),
  });

  const sample = {
    seq: 123n,
    owner: ADDR_A,
    prices: [10n, 20n, 30n],
    scores: [1.5, -2.25, 0],
    notes: Array.from({ length: 40 }, (_, i) => `n${i}`),
    u32Map: [[1, 100n], [2, 200n]] as const,
    fixVarMap: [[1, 'one'], [2, 'two']] as const,
    strFixMap: Array.from({ length: 70 }, (_, i) => [`k${String(i).padStart(2, '0')}`, i] as const),
    strStructMap: [['a', { label: 'alpha', qty: 1 }], ['b', { label: 'beta', qty: 2 }]] as const,
    addrSet: [ADDR_A, ADDR_B],
    strSet: Array.from({ length: 40 }, (_, i) => `t${String(i).padStart(2, '0')}`),
    memo: 'clean',
  };

  it('supports lazy StructView/ListView/MapView/SetView including O(log M + log B) lookup and MapView.values()', () => {
    const raw = Acct.encode(sample, { storageLen: 8192, editGen: 9 });
    const v = viewAccountVerified(Acct, raw);
    assert.equal(v.usedLen, raw.length - v.spareLen);
    assert.equal(v.storageLen, 8192);
    assert.equal(v.editGen, 9);

    // Private buffer snapshot: mutating raw after opening view must not affect view
    raw.fill(0);
    assert.equal(v.get('seq'), 123n);
    assert.equal(v.get('owner'), ADDR_A);
    assert.equal(v.get('memo'), 'clean');

    // Flat List<u64> view + typedArray
    const prices = v.get('prices');
    assert.equal(prices.len, 3);
    assert.equal(prices.get(1), 20n);
    assert.deepEqual([...prices], [10n, 20n, 30n]);
    assert.deepEqual([...prices.typedArray()], [10n, 20n, 30n]);
    assert.throws(() => prices.get(3), (e) => isBlubberError(e, 'IndexOutOfBounds'));

    const scores = v.get('scores');
    assert.deepEqual([...scores.typedArray()], [1.5, -2.25, 0]);

    // Chunked List<Str> view across B = 32 chunks
    const notes = v.get('notes');
    assert.equal(notes.len, 40);
    assert.equal(notes.get(0), 'n0');
    assert.equal(notes.get(31), 'n31');
    assert.equal(notes.get(32), 'n32');
    assert.equal(notes.get(39), 'n39');
    assert.equal([...notes].length, 40);
    assert.throws(() => notes.typedArray(), (e) => isBlubberError(e, 'InvalidSchema'));

    // Flat Map<u32, u64> + MapView.values()
    const fm = v.get('u32Map');
    assert.equal(fm.len, 2);
    assert.equal(fm.get(2), 200n);
    assert.equal(fm.has(99), false);
    assert.deepEqual([...fm.keys()], [1, 2]);
    assert.deepEqual([...fm.values()], [100n, 200n]);
    assert.deepEqual([...fm.entries()], [[1, 100n], [2, 200n]]);

    // Chunked Map<u32, Str>
    const fvm = v.get('fixVarMap');
    assert.equal(fvm.len, 2);
    assert.equal(fvm.get(1), 'one');
    assert.equal(fvm.get(2), 'two');
    assert.deepEqual([...fvm.values()], ['one', 'two']);

    // Multi-chunk Map<Str, u32> zero-separator-key binary search + values()
    const sfm = v.get('strFixMap');
    assert.equal(sfm.len, 70);
    assert.equal(sfm.get('k00'), 0);
    assert.equal(sfm.get('k31'), 31);
    assert.equal(sfm.get('k32'), 32);
    assert.equal(sfm.get('k63'), 63);
    assert.equal(sfm.get('k64'), 64);
    assert.equal(sfm.get('k69'), 69);
    assert.equal(sfm.get('missing'), undefined);
    assert.equal(sfm.has('k17'), true);
    assert.equal([...sfm.keys()].length, 70);
    assert.equal([...sfm.values()].length, 70);
    assert.equal([...sfm.values()][69], 69);

    // Chunked Map<Str, Struct> yields lazy StructViews from get(), values(), and entries()!
    const ssm = v.get('strStructMap');
    assert.equal(ssm.get('a')?.get('label'), 'alpha');
    assert.deepEqual([...ssm.values()].map((iv) => iv.get('qty')), [1, 2]);
    assert.deepEqual([...ssm.entries()].map(([k, iv]) => [k, iv.get('label')]), [['a', 'alpha'], ['b', 'beta']]);

    // Flat Set<Address> & Chunked Set<Str>
    const fs = v.get('addrSet');
    assert.equal(fs.len, 2);
    assert.equal(fs.has(ADDR_B), true);

    const ss = v.get('strSet');
    assert.equal(ss.len, 40);
    assert.equal(ss.has('t00'), true);
    assert.equal(ss.has('t31'), true);
    assert.equal(ss.has('t32'), true);
    assert.equal(ss.has('t39'), true);
    assert.equal(ss.has('nope'), false);
    assert.equal(ss.toArray().length, 40);
    assert.equal([...ss.values()].length, 40);

    assert.deepEqual(v.toObject(), Acct.decode(Acct.encode(sample)));
  });

  it('viewAccount is lazy (defers corrupt unaccessed sibling until touched or .validate()); viewAccountVerified rejects upfront', () => {
    const Simple = b.account('view:corrupt', { id: b.u64(), good: b.str(), bad: b.str() });
    const bytes = Simple.encode({ id: 5n, good: 'hello', bad: 'world' });
    // Corrupt the last byte of `bad` (invalid UTF-8 0xFF)
    bytes[bytes.length - 1] = 0xff;

    // Verified rejects upfront!
    assert.throws(() => viewAccountVerified(Simple, bytes), (e) => isBlubberError(e, 'InvalidUtf8'));
    assert.throws(() => Simple.viewVerified(bytes), (e) => isBlubberError(e, 'InvalidUtf8'));

    // Default lazy view opens O(1) after checking 16B envelope, reads valid siblings, throws on corrupt sibling or .validate()
    const lazy = viewAccount(Simple, bytes);
    assert.equal(lazy.get('id'), 5n);
    assert.equal(lazy.get('good'), 'hello');
    assert.throws(() => lazy.get('bad'), (e) => isBlubberError(e, 'InvalidUtf8'));
    assert.throws(() => lazy.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));

    const viaMethod = Simple.view(bytes);
    assert.equal(viaMethod.get('good'), 'hello');
    assert.throws(() => viaMethod.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));

    // Standalone viewValue (lazy) vs viewValueVerified (full-scan)
    const S = b.struct({ a: b.u32(), bad: b.str() });
    const sb = encodeValue(S, { a: 7, bad: 'ok' });
    sb[sb.length - 1] = 0xff;
    assert.throws(() => viewValueVerified(S, sb), (e) => isBlubberError(e, 'InvalidUtf8'));
    const sv = viewValue(S, sb);
    assert.equal(sv.get('a'), 7);
    assert.throws(() => sv.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));
  });

  it('rejects non-canonical NaN in Float32Array/Float64Array typedArray() and unsupported element types', () => {
    const F32List = b.list(b.f32());
    const bad = encodeValue(F32List, [Number.NaN]);
    bad[4] = 1; // non-canonical NaN
    const uv = viewValue(F32List, bad);
    assert.throws(() => uv.typedArray(), (e) => isBlubberError(e, 'InvalidFloat'));

    const BoolList = b.list(b.bool());
    const bv = viewValueVerified(BoolList, encodeValue(BoolList, [true, false]));
    assert.throws(() => (bv as any).typedArray(), (e) => isBlubberError(e, 'InvalidSchema'));

    // Fixed Set view
    const FS = b.set(b.address());
    const fsv = viewValueVerified(FS, encodeValue(FS, [ADDR_A, ADDR_B]));
    assert.equal(fsv.has(ADDR_B), true);
    assert.equal(fsv.len, 2);
  });

  it('includes [i] in ListView.get(i) error path for both fixed and variable lists', () => {
    const StrList = b.list(b.str());
    const raw = encodeValue(StrList, ['ok0', 'ok1', 'bad', 'ok3']);
    const badOff = Buffer.from(raw).indexOf(Buffer.from('bad'));
    assert.ok(badOff > 0);
    raw[badOff] = 0xff;
    const lv = viewValue(StrList, raw);
    assert.throws(
      () => lv.get(2),
      (e) => isBlubberError(e, 'InvalidUtf8') && formatPath(e.path) === '$[2]' && e.offset === badOff,
    );

    const BoolList = b.list(b.bool());
    const badBool = encodeValue(BoolList, [true, false, true]);
    badBool[4 + 1] = 2;
    const blv = viewValue(BoolList, badBool);
    assert.throws(
      () => blv.get(1),
      (e) => isBlubberError(e, 'InvalidBool') && formatPath(e.path) === '$[1]' && e.offset === 5,
    );
  });
});
