import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  AccountRole,
  type Address as KitAddress,
  type Codec as KitCodec,
  type DataSlice as KitDataSlice,
  type Decoder as KitDecoder,
  type EncodedAccount,
  type Encoder as KitEncoder,
  type GetProgramAccountsMemcmpFilter,
  type MaybeEncodedAccount,
  type TransactionSigner,
} from '@solana/kit';
import {
  b,
  mapToJsMap,
  none,
  some,
  type AccountView,
  type Infer,
  type InferInput,
  type ListView,
  type MapView,
  type SetView,
  type TaggedOption,
  type ValueView,
} from 'blubber-client';
import { kitAccount, kitInstruction, kitRegistry } from 'blubber-client/kit';
import type { InferJson, NonFiniteFloatJson } from 'blubber-client/json';

type AssertEqual<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const assertType = <_T extends true>() => {};

describe('TypeScript v0.8 type inference & @solana/kit compatibility', () => {
  it('infers exact output, input, view, JSON, and Kit types across all unified Wire v2 combinators', () => {
    const OrderId = b.newtype('OrderId', b.u64(), 0);
    const Status = b.enum([
      b.unit('Open', 0),
      b.tuple('Filled', 1, b.u64()),
      b.variant('Cancelled', 2, { reason: b.str() }),
    ]);
    const Acct = b.account('types:Order', {
      id: OrderId,
      owner: b.address(),
      tag: b.array(b.u8(), 4),
      score: b.f64(),
      opt: b.option(b.str()),
      topt: b.option(b.u32(), { tagged: true }),
      notes: b.list(b.str()),
      prices: b.list(b.u64()),
      book: b.map(b.str(), b.u64()),
      members: b.set(b.address()),
      status: Status,
    });

    type Out = Infer<typeof Acct>;
    type In = InferInput<typeof Acct>;
    type Json = InferJson<typeof Acct>;
    type View = AccountView<typeof Acct.schema.fields>;

    assertType<AssertEqual<Out['id'], bigint>>();
    assertType<AssertEqual<Out['tag'], readonly number[]>>();
    assertType<AssertEqual<Out['opt'], string | null>>();
    assertType<AssertEqual<Out['topt'], TaggedOption<number>>>();
    assertType<AssertEqual<Out['notes'], readonly string[]>>();
    assertType<AssertEqual<Out['book'], readonly (readonly [string, bigint])[]>>();
    assertType<AssertEqual<Out['members'], readonly KitAddress[]>>();
    assertType<AssertEqual<In['tag'], readonly number[] | Uint8Array | Omit<Uint8Array, 'copyWithin' | 'fill' | 'reverse' | 'set' | 'sort'> & { readonly [n: number]: number }>>();
    assertType<AssertEqual<Json['id'], string>>();
    assertType<AssertEqual<Json['score'], number | NonFiniteFloatJson>>();
    assertType<AssertEqual<ValueView<typeof Acct.schema.fields.notes>, ListView<ReturnType<typeof b.str>>>>();
    assertType<AssertEqual<ValueView<typeof Acct.schema.fields.book>, MapView<ReturnType<typeof b.str>, ReturnType<typeof b.u64>>>>();
    assertType<AssertEqual<ValueView<typeof Acct.schema.fields.members>, SetView<ReturnType<typeof b.address>>>>();

    // @solana/kit Codec/Decoder/Encoder/DataSlice/MemcmpFilter assignability (Account + standalone schemas!)
    const _dec: KitDecoder<Out> = Acct.decoder;
    const _enc: KitEncoder<In> = Acct.encoder;
    const _codec: KitCodec<In, Out> = Acct.codec;
    const _statusDec: KitDecoder<Infer<typeof Status>> = Status.codec;
    const _statusEnc: KitEncoder<InferInput<typeof Status>> = Status.codec;
    const _statusCodec: KitCodec<InferInput<typeof Status>, Infer<typeof Status>> = Status.codec;
    const _ntCodec: KitCodec<InferInput<typeof OrderId>, Infer<typeof OrderId>> = OrderId.codec;
    const _slice: KitDataSlice = Acct.fixedPrefixDataSlice;
    const _filters: readonly GetProgramAccountsMemcmpFilter[] = Acct.memcmpFilters({ where: { id: 1n } });
    const _kit = kitAccount(Acct, '11111111111111111111111111111111' as KitAddress);
    const _reg = kitRegistry(b.registry([Acct]), '11111111111111111111111111111111' as KitAddress);
    const _ixKit = kitInstruction(Status, '11111111111111111111111111111111' as KitAddress<'11111111111111111111111111111111'>);

    const _checkIx = (signer: TransactionSigner) => {
      const ix = _ixKit.build(
        [{ address: signer.address, role: AccountRole.WRITABLE_SIGNER, signer }],
        { __kind: 'Cancelled', reason: 'done' },
      );
      const parsed: Infer<typeof Status> = _ixKit.decode(ix);
      const tried = _ixKit.tryDecode(ix);
      return [ix, parsed, tried];
    };
    assert.ok(_statusDec && _statusEnc && _statusCodec && _ntCodec && typeof _checkIx === 'function');

    type LitAddr = '11111111111111111111111111111111';
    assertType<AssertEqual<Awaited<ReturnType<typeof _kit.fetch<LitAddr>>>['address'], KitAddress<LitAddr>>>();
    assertType<AssertEqual<Awaited<ReturnType<typeof _kit.fetchMaybe<LitAddr>>>['address'], KitAddress<LitAddr>>>();
    assertType<AssertEqual<Awaited<ReturnType<typeof _reg.fetch<LitAddr>>>['address'], KitAddress<LitAddr>>>();
    assertType<AssertEqual<Awaited<ReturnType<typeof _reg.fetchMaybe<LitAddr>>>['address'], KitAddress<LitAddr>>>();

    const _checkKit = (e: EncodedAccount, m: MaybeEncodedAccount) => {
      const a = _kit.decode(e);
      const maybe = _kit.decode(m);
      const v: View = _kit.view(e).data;
      const vv: View = _kit.viewVerified(e).data;
      const r = _reg.decode(e);
      const rv = _reg.viewVerified(e);
      return [a, maybe, v, vv, r, rv];
    };

    assert.ok(_dec && _enc && _codec && _slice && _filters);
    assert.equal(typeof _checkKit, 'function');
    assert.equal(typeof mapToJsMap, 'function');
    assert.equal(typeof none, 'function');
    assert.equal(typeof some, 'function');
  });
});
