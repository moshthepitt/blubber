import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { AccountRole, address, lamports, type EncodedAccount, type MaybeEncodedAccount } from '@solana/kit';
import { b, FLAG_CLOSED, FLAG_CPI_LOCK, isBlubberError, none, some } from 'blubber-client';
import { kitAccount, kitInstruction, kitRegistry } from 'blubber-client/kit';
import { fromJsonValue, toJsonValue } from 'blubber-client/json';

const PROG_A = address('TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA');
const PROG_B = address('SysvarRent111111111111111111111111111111111');
const ACCT_1 = address('11111111111111111111111111111111');
const ACCT_2 = address('MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr');

function mkEncoded(data: Uint8Array, overrides: Partial<EncodedAccount> = {}): EncodedAccount {
  return {
    address: ACCT_1,
    data: data as any,
    executable: false,
    lamports: lamports(1_000_000n),
    programAddress: PROG_A,
    space: BigInt(data.length),
    ...overrides,
  };
}

describe('blubber-client/kit: fail-closed kitAccount & kitRegistry', () => {
  const Note = b.account('kit:Note', { id: b.u64(), owner: b.address(), body: b.str() });
  const Flag = b.account('kit:Flag', { active: b.bool() });
  const Reg = b.registry([Note, Flag]);
  const noteKit = kitAccount(Note, PROG_A);
  const regKit = kitRegistry(Reg, PROG_A);

  it('enforces programAddress, !executable, lamports > 0n, ver === 2, !CLOSED, !CPI_LOCK, and owned snapshot', () => {
    const raw = Note.encode({ id: 7n, owner: PROG_A, body: 'hello' }, { storageLen: 128, editGen: 4 });
    const enc = mkEncoded(raw);

    const dec = noteKit.decode(enc);
    assert.deepEqual(dec.data, { id: 7n, owner: PROG_A, body: 'hello' });
    assert.deepEqual(dec.blubber, { usedLen: 16 + 40 + 5, storageLen: 128, spareLen: 128 - 61, editGen: 4 });

    // Private owned buffer copy: mutating original encoded.data after view/viewVerified must not corrupt view
    const rawMut = raw.slice();
    const encMut = mkEncoded(rawMut);
    const viewed = noteKit.view(encMut);
    rawMut.fill(0);
    assert.equal(viewed.data.get('id'), 7n);
    assert.equal(viewed.data.get('body'), 'hello');

    // WrongOwner
    assert.throws(() => noteKit.decode(mkEncoded(raw, { programAddress: PROG_B })), (e) => isBlubberError(e, 'WrongOwner'));
    // Executable -> Unauthorized
    assert.throws(() => noteKit.decode(mkEncoded(raw, { executable: true })), (e) => isBlubberError(e, 'Unauthorized'));
    // Zero lamports -> Closed
    assert.throws(() => noteKit.decode(mkEncoded(raw, { lamports: lamports(0n) })), (e) => isBlubberError(e, 'Closed'));
    // Tombstone [0xFF; 8] -> Closed
    const tomb = raw.slice(); tomb.fill(0xff, 0, 8);
    assert.throws(() => noteKit.decode(mkEncoded(tomb)), (e) => isBlubberError(e, 'Closed'));
    // FLAG_CLOSED -> Closed
    const closed = raw.slice(); closed[13] = FLAG_CLOSED;
    assert.throws(() => noteKit.decode(mkEncoded(closed)), (e) => isBlubberError(e, 'Closed'));
    // FLAG_CPI_LOCK -> CpiLocked
    const locked = raw.slice(); locked[13] = FLAG_CPI_LOCK;
    assert.throws(() => noteKit.decode(mkEncoded(locked)), (e) => isBlubberError(e, 'CpiLocked'));
    // Bad version -> UnsupportedVersion
    const badVer = raw.slice(); badVer[12] = 1;
    assert.throws(() => noteKit.decode(mkEncoded(badVer)), (e) => isBlubberError(e, 'UnsupportedVersion'));

    // MaybeEncodedAccount missing -> exists: false
    const missing: MaybeEncodedAccount = { address: ACCT_1, exists: false };
    assert.deepEqual(noteKit.decode(missing), { address: ACCT_1, exists: false });
    assert.deepEqual(regKit.decode(missing), { address: ACCT_1, exists: false });

    // Lazy-by-default view defers corrupt trailing field; viewVerified rejects upfront
    const badBody = raw.slice(); badBody[60] = 0xff;
    assert.throws(() => noteKit.viewVerified(mkEncoded(badBody)), (e) => isBlubberError(e, 'InvalidUtf8'));
    const lazy = noteKit.view(mkEncoded(badBody));
    assert.equal(lazy.data.get('id'), 7n);
    assert.throws(() => lazy.data.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));

    // kitRegistry view (lazy) vs viewVerified (full-scan)
    assert.throws(() => regKit.viewVerified(mkEncoded(badBody)), (e) => isBlubberError(e, 'InvalidUtf8'));
    const regLazy = regKit.view(mkEncoded(badBody));
    assert.equal(regLazy.namespace, 'kit:Note');
    assert.throws(() => regLazy.data.validate(), (e) => isBlubberError(e, 'InvalidUtf8'));
  });

  it('fetches via mock @solana/kit RPC: fetch, fetchMaybe, fetchAll, fetchFixedPrefix, fetchProgram, and kitRegistry', async () => {
    const noteRaw = Note.encode({ id: 99n, owner: PROG_A, body: 'rpc-ok' }, { storageLen: 96, editGen: 2 });
    const flagRaw = Flag.encode({ active: true }, { storageLen: 32, editGen: 1 });
    const unknownRaw = new Uint8Array(32).fill(0x42);

    const toInfo = (bytes: Uint8Array, slice?: { offset: number; length: number }) => {
      const sl = slice ? bytes.subarray(slice.offset, slice.offset + slice.length) : bytes;
      return {
        data: [Buffer.from(sl).toString('base64'), 'base64'] as const,
        executable: false,
        lamports: lamports(500_000n),
        owner: PROG_A,
        space: BigInt(bytes.length),
      };
    };

    const byAddr = new Map<string, Uint8Array>([[ACCT_1, noteRaw], [ACCT_2, flagRaw]]);
    const rpc: any = {
      getAccountInfo: (a: string) => ({ send: async () => ({ value: byAddr.has(a) ? toInfo(byAddr.get(a)!) : null }) }),
      getMultipleAccounts: (addrs: string[], cfg?: { dataSlice?: { offset: number; length: number } }) => ({
        send: async () => ({ value: addrs.map((a) => (byAddr.has(a) ? toInfo(byAddr.get(a)!, cfg?.dataSlice) : null)) }),
      }),
      getProgramAccounts: (_pid: string, cfg?: { dataSlice?: { offset: number; length: number }; filters?: unknown[] }) => ({
        send: async () => {
          if (cfg?.filters?.length) return [{ pubkey: ACCT_1, account: toInfo(noteRaw, cfg.dataSlice) }];
          return [
            { pubkey: ACCT_1, account: toInfo(noteRaw, cfg?.dataSlice) },
            { pubkey: ACCT_2, account: toInfo(flagRaw, cfg?.dataSlice) },
            { pubkey: PROG_B, account: toInfo(unknownRaw, cfg?.dataSlice) },
          ];
        },
      }),
    };

    const one = await noteKit.fetch(rpc, ACCT_1);
    assert.equal(one.data.id, 99n);
    assert.equal(one.blubber.editGen, 2);

    const maybeMiss = await noteKit.fetchMaybe(rpc, PROG_B);
    assert.equal(maybeMiss.exists, false);

    // >100 addresses chunking in fetchAllMaybe
    const manyAddrs = Array.from({ length: 105 }, (_, i) => (i === 0 ? ACCT_1 : PROG_B));
    const many = await noteKit.fetchAllMaybe(rpc, manyAddrs);
    assert.equal(many.length, 105);
    assert.equal(many[0]!.exists, true);
    assert.equal(many[104]!.exists, false);

    // fetchFixedPrefix
    const pfxs = await noteKit.fetchFixedPrefix(rpc, [ACCT_1, PROG_B]);
    assert.equal(pfxs[0]!.exists, true);
    if (pfxs[0]!.exists) assert.deepEqual(pfxs[0]!.data, { id: 99n, owner: PROG_A });
    assert.equal(pfxs[1]!.exists, false);

    // fetchProgram & fetchProgramFixedPrefixes
    const progRows = await noteKit.fetchProgram(rpc, { where: { id: 99n } });
    assert.equal(progRows.length, 1);
    assert.equal(progRows[0]!.data.body, 'rpc-ok');

    const progPfxs = await noteKit.fetchProgramFixedPrefixes(rpc);
    assert.equal(progPfxs.length, 1);
    assert.equal(progPfxs[0]!.data.id, 99n);

    // kitRegistry fetchProgram: default throws on unknown, onUnknown: 'skip' skips unknown
    await assert.rejects(() => regKit.fetchProgram(rpc), (e) => isBlubberError(e, 'Discriminator'));
    const skipped = await regKit.fetchProgram(rpc, { onUnknown: 'skip' });
    assert.equal(skipped.length, 2);
    assert.equal(skipped[0]!.namespace, 'kit:Note');
    assert.equal(skipped[1]!.namespace, 'kit:Flag');

    // kitRegistry fetchProgram filters [0xFF; 8] tombstone accounts by default (`includeClosed?: false`)
    const tomb = new Uint8Array(16);
    tomb.fill(0xff, 0, 8);
    tomb[12] = 2;
    tomb[13] = 1;
    const tombRpc = {
      getProgramAccounts: () => ({
        send: async () => [
          { pubkey: ACCT_1, account: { data: [Buffer.from(Note.encode({ id: 1n, owner: PROG_A, body: 'live' })).toString('base64'), 'base64'], executable: false, lamports: 1_000_000n, owner: PROG_A, space: 64n } },
          { pubkey: ACCT_2, account: { data: [Buffer.from(tomb).toString('base64'), 'base64'], executable: false, lamports: 1_000_000n, owner: PROG_A, space: 16n } },
        ],
      }),
    } as any;
    const liveOnly = await regKit.fetchProgram(tombRpc);
    assert.equal(liveOnly.length, 1);
    assert.equal(liveOnly[0]!.namespace, 'kit:Note');
    await assert.rejects(() => regKit.fetchProgram(tombRpc, { includeClosed: true }), (e) => isBlubberError(e, 'Closed'));

    // Unknown non-Blubber account whose byte 13 happens to be odd MUST still throw Discriminator (not be skipped as tombstone)
    const oddUnknown = new Uint8Array(24);
    oddUnknown[0] = 0x42;
    oddUnknown[12] = 2;
    oddUnknown[13] = 1;
    const oddRpc = {
      getProgramAccounts: () => ({
        send: async () => [
          { pubkey: PROG_B, account: { data: [Buffer.from(oddUnknown).toString('base64'), 'base64'], executable: false, lamports: 1_000_000n, owner: PROG_A, space: 24n } },
        ],
      }),
    } as any;
    await assert.rejects(() => regKit.fetchProgram(oddRpc), (e) => isBlubberError(e, 'Discriminator'));

    // schema.codec.read(buf, o) returns exact [data, o + usedLen] even with trailing spare bytes
    const padded = new Uint8Array(100);
    const frame = Note.encode({ id: 7n, owner: PROG_A, body: 'abc' }, { storageLen: 64 });
    padded.set(frame, 10);
    const [decoded, endOff] = Note.codec.read(padded, 10);
    assert.equal(decoded.id, 7n);
    assert.equal(decoded.body, 'abc');
    assert.equal(endOff, 10 + 16 + 8 + 32 + 3);
  });

  it('supports standalone Schema methods, frozen null-proto SCHEMA_PROTO, composable fixed codec.read, and fail-closed kitInstruction', () => {
    const Ix = b.enum([
      b.unit('Close', 0),
      b.tuple('Deposit', 1, b.u64()),
      b.variant('Update', 2, { active: b.bool(), memo: b.str(), payload: b.list(b.u8()) }),
    ]);
    const Pair = b.fixedStruct({ a: b.u32(), b: b.u64() });

    // Frozen null-prototype SCHEMA_PROTO blocks global prototype pollution
    const proto = Object.getPrototypeOf(Ix);
    assert.equal(Object.getPrototypeOf(proto), null);
    assert.equal(Object.isFrozen(proto), true);
    assert.throws(() => { (proto as any).encode = () => new Uint8Array(); }, TypeError);

    // Direct Schema.encode / decode / tryDecode / codec
    const raw = Ix.encode({ __kind: 'Update', active: true, memo: 'hi', payload: new Uint8Array([1, 2, 3]) });
    assert.deepEqual(Ix.decode(raw), { __kind: 'Update', active: true, memo: 'hi', payload: [1, 2, 3] });
    const okRes = Ix.tryDecode(raw);
    assert.equal(okRes.ok, true);
    const badRes = Ix.tryDecode(new Uint8Array([99]));
    assert.equal(badRes.ok, false);
    if (!badRes.ok) assert.equal(badRes.error.kind, 'InvalidTag');

    // Fixed schema codec.decode rejects trailing bytes; codec.read slices exact fixedWidth for Codama composition!
    const pairBytes = Pair.encode({ a: 7, b: 99n });
    assert.deepEqual(Pair.codec.decode(pairBytes), { a: 7, b: 99n });
    const withTrailing = new Uint8Array(pairBytes.length + 4);
    withTrailing.set(pairBytes, 2);
    withTrailing[pairBytes.length + 2] = 0xAB;
    assert.throws(() => Pair.codec.decode(withTrailing, 2), (e) => isBlubberError(e, 'InvalidBoundary'));
    const [pairVal, pairNext] = Pair.codec.read(withTrailing, 2);
    assert.deepEqual(pairVal, { a: 7, b: 99n });
    assert.equal(pairNext, 2 + 12);
    assert.throws(() => Pair.codec.read(pairBytes, 4), (e) => isBlubberError(e, 'Truncated') && e.offset === 0);
    assert.throws(() => b.variant('BadArr', 0, [b.u8()] as any), (e) => isBlubberError(e, 'InvalidSchema'));

    // codec.write enforces Theorem A (zero partial writes on Capacity)
    const small = new Uint8Array(8).fill(0xEE);
    assert.throws(() => Pair.codec.write({ a: 1, b: 2n }, small, 0), (e) => isBlubberError(e, 'Capacity'));
    assert.deepEqual(small, new Uint8Array(8).fill(0xEE));
    const exact = new Uint8Array(14);
    assert.equal(Pair.codec.write({ a: 7, b: 99n }, exact, 2), 14);
    assert.equal(Pair.codec.getSizeFromValue({ a: 7, b: 99n }), 12);

    // kitInstruction: bind-time address validation (incl. null/undefined & non-string Uint8Array(32)) + decode/tryDecode
    assert.throws(() => kitInstruction(Ix, null as any), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => kitInstruction(Ix, undefined as any), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => kitInstruction(Ix, 'not-a-valid-address' as any), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => kitInstruction(Ix, { address: new Uint8Array(32) } as any), (e) => isBlubberError(e, 'InvalidSchema'));
    const ixKit = kitInstruction(Ix, PROG_A);
    const built = ixKit.build([{ address: ACCT_1, role: AccountRole.WRITABLE }], { __kind: 'Deposit', value: 42n });
    assert.equal(built.programAddress, PROG_A);
    assert.deepEqual(ixKit.decode(built), { __kind: 'Deposit', value: 42n });
    const parsedOk = ixKit.tryDecode(built);
    assert.equal(parsedOk.ok, true);

    assert.throws(() => ixKit.decode(null as any), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => ixKit.decode({ ...built, programAddress: PROG_B }), (e) => isBlubberError(e, 'WrongOwner'));
    assert.throws(() => ixKit.decode({ programAddress: PROG_A }), (e) => isBlubberError(e, 'Truncated'));
    assert.throws(() => ixKit.decode({ programAddress: PROG_A, data: 'abc' as any }), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(
      () => ixKit.decode({ ...built, data: new Uint8Array([...built.data, 0]) }),
      (e) => isBlubberError(e, 'InvalidBoundary'),
    );
    const badIx = ixKit.tryDecode({ ...built, programAddress: PROG_B });
    assert.equal(badIx.ok, false);
    if (!badIx.ok) assert.equal(badIx.error.kind, 'WrongOwner');
    const nullProtoAddr = ixKit.tryDecode({ ...built, programAddress: Object.create(null) } as any);
    assert.equal(nullProtoAddr.ok, false);
    if (!nullProtoAddr.ok) assert.equal(nullProtoAddr.error.kind, 'WrongOwner');
    const symAddr = ixKit.tryDecode({ ...built, programAddress: Symbol('x') } as any);
    assert.equal(symAddr.ok, false);
    if (!symAddr.ok) assert.equal(symAddr.error.kind, 'WrongOwner');
  });
});

describe('blubber-client/json: lossless Wire v2 JSON roundtrips', () => {
  it('roundtrips all Wire v2 types losslessly including u128, i128, non-finite floats, -0, sets, maps, arrays, newtypes, enums', () => {
    const Nt = b.newtype('Score', b.u64(), 1);
    const E = b.enum([
      b.unit('Zero', 0),
      b.tuple('One', 1, b.u128()),
      b.variant('Two', 2, { a: b.i128(), b: b.f64() }),
      b.tuple('Three', 3, b.i64(), b.u64()),
    ]);
    const multiTuple = { __kind: 'Three' as const, 0: -7n, 1: 42n };
    assert.deepEqual(fromJsonValue(E, JSON.parse(JSON.stringify(toJsonValue(E, multiTuple)))), multiTuple);
    const Acct = b.account('json:Full', {
      id: Nt,
      big: b.u128(),
      neg: b.i128(),
      f1: b.f32(),
      f2: b.f64(),
      f3: b.f64(),
      f4: b.f64(),
      arr: b.array(b.u8(), 3),
      addr: b.address(),
      opt: b.option(b.str()),
      topt: b.option(b.u64(), { tagged: true }),
      cl: b.list(b.str()),
      pm: b.map(b.str(), b.u64(), { as: 'map' }),
      ps: b.set(b.u32(), { as: 'set' }),
      en: E,
    });

    const value = {
      id: 42n,
      big: (1n << 127n) + 9n,
      neg: -(1n << 120n),
      f1: Number.NaN,
      f2: Infinity,
      f3: -Infinity,
      f4: -0,
      arr: [1, 2, 3],
      addr: PROG_A,
      opt: 'ok',
      topt: some(100n),
      cl: ['x', 'y'],
      pm: new Map([['k1', 1n], ['k2', 2n]]),
      ps: new Set([10, 20]),
      en: { __kind: 'Two' as const, a: -99n, b: -0 },
    };

    const json = toJsonValue(Acct, value);
    const wireJson = JSON.parse(JSON.stringify(json));
    assert.equal(wireJson.f1, 'NaN');
    assert.equal(wireJson.f2, 'Infinity');
    assert.equal(wireJson.f3, '-Infinity');
    assert.equal(wireJson.f4, '-0');
    assert.equal(wireJson.big, value.big.toString());

    const back = fromJsonValue(Acct, wireJson);
    assert.equal(Number.isNaN(back.f1), true);
    assert.equal(back.f2, Infinity);
    assert.equal(back.f3, -Infinity);
    assert.equal(Object.is(back.f4, -0), true);
    assert.equal(back.big, value.big);
    assert.equal(back.neg, value.neg);
    assert.ok(back.pm instanceof Map && back.pm.get('k2') === 2n);
    assert.ok(back.ps instanceof Set && back.ps.has(20));
    assert.deepEqual(back.topt, some(100n));
    assert.deepEqual(toJsonValue(b.option(b.u8(), { tagged: true }), none()), none());

    // Duplicate map/set keys rejected in both fromJsonValue and toJsonValue
    assert.throws(() => fromJsonValue(b.map(b.str(), b.u8()), [['a', 1], ['a', 2]]), (e) => isBlubberError(e, 'DuplicateKey'));
    assert.throws(() => toJsonValue(b.map(b.str(), b.u8()), [['a', 1], ['a', 2]]), (e) => isBlubberError(e, 'DuplicateKey'));
    assert.throws(() => toJsonValue(b.set(b.str()), ['x', 'x']), (e) => isBlubberError(e, 'DuplicateKey'));
    assert.throws(() => toJsonValue(b.set(b.u64()), [7n, 7n]), (e) => isBlubberError(e, 'DuplicateKey'));
    // Bad bigint string rejected
    assert.throws(() => fromJsonValue(b.u64(), 'not-a-number'), (e) => isBlubberError(e, 'InvalidSchema'));
    // Uint8Array address accepted in toJsonValue and encoded as base58 string
    const rawAddr = new Uint8Array(32).fill(7);
    const addrJson = toJsonValue(b.address(), rawAddr);
    assert.equal(typeof addrJson, 'string');
    assert.equal(fromJsonValue(b.address(), addrJson), addrJson);
    // Account with a fixed field literally named `encoding` still works in memcmpFilters
    const EncAcct = b.account('test:EncAcct', { encoding: b.u8(), flag: b.bool() });
    const filters = EncAcct.memcmpFilters({ encoding: 7 });
    assert.equal(filters.length, 2);
    assert.equal(filters[1]!.memcmp.offset, 16n);

    // toJsonValue sorts map & set entries in canonical wire-key order regardless of JS insertion order
    assert.deepEqual(
      toJsonValue(b.map(b.str(), b.u8()), new Map([['z', 1], ['a', 2], ['m', 3]])),
      [['a', 2], ['m', 3], ['z', 1]],
    );
    assert.deepEqual(
      toJsonValue(b.set(b.i32()), new Set([10, -5, 0, -100])),
      [-100, -5, 0, 10],
    );
  });
});
