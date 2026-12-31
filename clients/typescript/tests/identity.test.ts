import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { describe, it } from 'node:test';
import { b, computeAccountIdentity, encodeWireDescriptor, identityPreimage, isBlubberError } from 'blubber-client';

const toHex = (u: Uint8Array) => Buffer.from(u).toString('hex');
const u32le = (n: number) => [n & 255, (n >>> 8) & 255, (n >>> 16) & 255, (n >>> 24) & 255];
const u16le = (n: number) => [n & 255, (n >>> 8) & 255];
const lp = (bytes: number[] | Uint8Array) => [...u32le(bytes.length), ...bytes];
const lpStr = (s: string) => lp([...Buffer.from(s, 'utf8')]);

function refIdentity(ns: string, epoch: number, desc: number[]): Uint8Array {
  const preimage = new Uint8Array([
    ...Buffer.from('blubber\0schema\0v2\0', 'utf8'),
    ...u32le(2),
    ...lpStr(ns),
    ...u32le(epoch),
    ...lp(desc),
  ]);
  return new Uint8Array(createHash('sha256').update(preimage).digest().subarray(0, 8));
}

describe('Identity v2: Exact SHA-256 preimage & WireDescriptor tags 1..=15 parity with Rust', () => {
  it('matches exact reference preimage & SHA-256 for all 15 WireDescriptor tags', () => {
    const OrderId = b.newtype('OrderId', b.u64(), 7);
    const StateEnum = b.fixedEnum([b.unit('Idle', 0), b.tuple('Active', 2, b.u16())], { padded: true });
    const Acct = b.account(
      'test:AllTags',
      {
        u: b.u32(),
        s: b.i16(),
        ok: b.bool(),
        addr: b.address(),
        arr: b.array(b.u8(), 4),
        nt: OrderId,
        f32: b.f32(),
        f64: b.f64(),
        fopt: b.fixedOption(b.u8()),
        st: StateEnum,
        txt: b.str(),
        vopt: b.option(b.str()),
        lu16: b.list(b.u16()),
        lstr: b.list(b.str()),
        mflat: b.map(b.u32(), b.u64()),
        mvar: b.map(b.str(), b.u8()),
        sflat: b.set(b.address()),
        sstr: b.set(b.str()),
      },
      { epoch: 3 },
    );

    // Manually construct the exact Rust WireDescriptor::encode_vec bytes for Tag 9 struct
    const dU32 = [1, 4];
    const dI16 = [2, 2];
    const dBool = [3];
    const dAddr = [4];
    const dArr = [12, ...u32le(4), ...lp([1, 1])];
    const dNt = [10, ...lpStr('OrderId'), ...u32le(7), ...lp([1, 8])];
    const dF32 = [13];
    const dF64 = [14];
    const dFopt = [6, 2, ...lp([1, 1])];
    const dEnum = [11, 3, ...u16le(2), 0, ...lpStr('Idle'), 0, 2, ...lpStr('Active'), 1, ...lp([1, 2])];
    const dStr = [5];
    const dVopt = [6, 1, ...lp(dStr)];
    const dLu16 = [7, ...lp([1, 2])];
    const dLstr = [7, ...lp(dStr)];
    const dMflat = [8, ...lp(dU32), ...lp([1, 8])];
    const dMvar = [8, ...lp(dStr), ...lp([1, 1])];
    const dSflat = [15, ...lp(dAddr)];
    const dSstr = [15, ...lp(dStr)];

    const fixedBytes = 4 + 2 + 1 + 32 + 4 + 8 + 4 + 8 + 2 + 3; // 68
    const expectedDesc = [
      9, ...u32le(fixedBytes), ...u16le(18),
      0, ...u32le(0), ...lpStr('u'), ...lp(dU32),
      0, ...u32le(4), ...lpStr('s'), ...lp(dI16),
      0, ...u32le(6), ...lpStr('ok'), ...lp(dBool),
      0, ...u32le(7), ...lpStr('addr'), ...lp(dAddr),
      0, ...u32le(39), ...lpStr('arr'), ...lp(dArr),
      0, ...u32le(43), ...lpStr('nt'), ...lp(dNt),
      0, ...u32le(51), ...lpStr('f32'), ...lp(dF32),
      0, ...u32le(55), ...lpStr('f64'), ...lp(dF64),
      0, ...u32le(63), ...lpStr('fopt'), ...lp(dFopt),
      0, ...u32le(65), ...lpStr('st'), ...lp(dEnum),
      1, ...u32le(0), ...lpStr('txt'), ...lp(dStr),
      1, ...u32le(1), ...lpStr('vopt'), ...lp(dVopt),
      1, ...u32le(2), ...lpStr('lu16'), ...lp(dLu16),
      1, ...u32le(3), ...lpStr('lstr'), ...lp(dLstr),
      1, ...u32le(4), ...lpStr('mflat'), ...lp(dMflat),
      1, ...u32le(5), ...lpStr('mvar'), ...lp(dMvar),
      1, ...u32le(6), ...lpStr('sflat'), ...lp(dSflat),
      1, ...u32le(7), ...lpStr('sstr'), ...lp(dSstr),
    ];

    assert.equal(toHex(Acct.wireDescriptorBytes), toHex(new Uint8Array(expectedDesc)));
    assert.equal(toHex(Acct.discriminator), toHex(refIdentity('test:AllTags', 3, expectedDesc)));
    const pre = identityPreimage('test:AllTags', 3, Acct.wireDescriptorBytes);
    assert.equal(toHex(computeAccountIdentity('test:AllTags', 3, Acct.wireDescriptorBytes)), toHex(Acct.discriminator));
    assert.equal(Buffer.from(pre.subarray(0, 18)).toString('utf8'), 'blubber\0schema\0v2\0');
  });

  it('distinguishes Address vs [u8; 32] vs [u64; 4], List<Str> (Tag 7) vs Set<Str> (Tag 15), Newtype domains, wireNames, and named vs tuple enum variants', () => {
    const aAddr = b.account('id:cmp', { x: b.address() });
    const aU8x32 = b.account('id:cmp', { x: b.array(b.u8(), 32) });
    const aU64x4 = b.account('id:cmp', { x: b.array(b.u64(), 4) });
    assert.notEqual(aAddr.discriminatorHex, aU8x32.discriminatorHex);
    assert.notEqual(aAddr.discriminatorHex, aU64x4.discriminatorHex);
    assert.notEqual(aU8x32.discriminatorHex, aU64x4.discriminatorHex);

    // List<Str> (Tag 7) and Set<Str> (Tag 15) are wire-identical for sorted strings but have distinct identities!
    const aListStr = b.account('id:coll', { x: b.list(b.str()) });
    const aSetStr = b.account('id:coll', { x: b.set(b.str()) });
    assert.notEqual(aListStr.discriminatorHex, aSetStr.discriminatorHex);

    // Newtype domain separation & epoch
    const aRaw = b.account('id:nt', { id: b.u64() });
    const aOrder0 = b.account('id:nt', { id: b.newtype('OrderId', b.u64(), 0) });
    const aOrder1 = b.account('id:nt', { id: b.newtype('OrderId', b.u64(), 1) });
    const aAcct0 = b.account('id:nt', { id: b.newtype('AccountId', b.u64(), 0) });
    const set = new Set([aRaw.discriminatorHex, aOrder0.discriminatorHex, aOrder1.discriminatorHex, aAcct0.discriminatorHex]);
    assert.equal(set.size, 4);

    // wireName override preserves identity when JS identifier changes, and changes identity when wireName changes
    const aRustName = b.account('id:wn', { created_at: b.u64() });
    const aCamelSameWire = b.account('id:wn', { createdAt: b.u64() }, { wireNames: { createdAt: 'created_at' } });
    const aCamelDiffWire = b.account('id:wn', { createdAt: b.u64() });
    assert.equal(aRustName.discriminatorHex, aCamelSameWire.discriminatorHex);
    assert.notEqual(aRustName.discriminatorHex, aCamelDiffWire.discriminatorHex);

    // 1-field named enum variant wraps in Struct (Tag 9), distinct from 1-field tuple variant
    const eTuple = b.enum([b.tuple('One', 0, b.u32())]);
    const eNamed = b.enum([b.variant('One', 0, { x: b.u32() })]);
    assert.notEqual(toHex(encodeWireDescriptor(eTuple)), toHex(encodeWireDescriptor(eNamed)));

    // Reject [0;8] and [0xFF;8]
    assert.throws(() => b.account('id:bad', { x: b.u8() }, { discriminator: new Uint8Array(8) }), (e) => isBlubberError(e, 'InvalidSchema'));
    assert.throws(() => b.account('id:tombstone', { x: b.u8() }, { discriminator: new Uint8Array(8).fill(0xff) }), (e) => isBlubberError(e, 'InvalidSchema'));
  });
});
