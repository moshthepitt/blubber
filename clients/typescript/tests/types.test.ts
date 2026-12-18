import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type {
  Address as KitAddress,
  Codec as KitCodec,
  DataSlice as KitDataSlice,
  Decoder as KitDecoder,
  EncodedAccount,
  Encoder as KitEncoder,
  GetAccountInfoApi,
  GetProgramAccountsMemcmpFilter,
  MaybeEncodedAccount,
  Rpc,
} from '@solana/kit';
import {
  b,
  mapToJsMap,
  none,
  some,
  type Infer,
  type InferInput,
  type TaggedOption,
} from 'blubber-client';
import type { InferJson, NonFiniteFloatJson } from 'blubber-client/json';
import type { ValueView } from 'blubber-client/view';
import {
  decodeBlubberAccount,
  decodeBlubberFixedPrefix,
  fetchBlubberAccount,
  type BlubberAccount,
  type MaybeBlubberAccount,
} from 'blubber-client/kit';

type Equal<A, B> =
  (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const assertType = <T extends true>(): void => {
  void (0 as unknown as T);
};

const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
const Tier = b.fixedEnum([b.unit('None'), b.tuple('Low', b.u16()), b.tuple('High', b.u32())], {
  padded: true,
});
const State = b.enum([
  b.unit('Idle'),
  b.tuple('Count', b.u64()),
  b.variant('Named', { owner: b.address(), note: b.str() }),
]);

const TestAccount = b.account('test:types', {
  authority: b.address(),
  counter: b.u64(),
  signedBig: b.i128(),
  limits: Limits,
  tier: Tier,
  fopt: b.fixedOption(b.u32()),
  topt: b.taggedOption(b.str()),
  optTagged: b.option(b.u16(), { tagged: true }),
  note: b.str(),
  raw: b.bytes(4),
  blob: b.byteList(),
  balances: b.map(b.address(), b.u64()),
  jsBalances: b.map(b.address(), b.u64(), { as: 'map' }),
  ratio: b.f64(),
  customTag: b.custom({ namespace: 'test:tag', epoch: 0 }, b.u32()),
  state: State,
});

type Decoded = Infer<typeof TestAccount>;
type Input = InferInput<typeof TestAccount>;
type JsonForm = InferJson<typeof TestAccount>;

// 1. Exact inferred field types
assertType<Equal<Decoded['counter'], bigint>>();
assertType<Equal<Decoded['signedBig'], bigint>>();
assertType<Equal<Decoded['fopt'], number | null>>();
assertType<Equal<Decoded['topt'], TaggedOption<string>>>();
assertType<Equal<Decoded['optTagged'], TaggedOption<number>>>();
assertType<Equal<Decoded['raw'], Uint8Array>>();
assertType<Equal<Decoded['blob'], Uint8Array>>();
assertType<Equal<Decoded['balances'], readonly (readonly [Decoded['authority'], bigint])[]>>();
assertType<Equal<Decoded['jsBalances'], ReadonlyMap<Decoded['authority'], bigint>>>();
assertType<Equal<Decoded['customTag'], number>>();

// 2. Lossless JSON inferred types
assertType<Equal<JsonForm['counter'], string>>();
assertType<Equal<JsonForm['signedBig'], string>>();
assertType<Equal<JsonForm['raw'], string>>();
assertType<Equal<JsonForm['blob'], string>>();
assertType<Equal<JsonForm['ratio'], number | NonFiniteFloatJson>>();
assertType<Equal<JsonForm['jsBalances'], readonly (readonly [string, string])[]>>();
assertType<Equal<JsonForm['note'], string>>();
const FloatEnum = b.enum([b.unit('Empty'), b.tuple('Score', b.f64()), b.variant('Range', { lo: b.f32(), hi: b.u64() })]);
type FloatEnumJson = InferJson<typeof FloatEnum>;
assertType<
  Equal<
    FloatEnumJson,
    | { readonly __kind: 'Empty' }
    | { readonly __kind: 'Score'; readonly value: number | NonFiniteFloatJson }
    | { readonly __kind: 'Range'; readonly lo: number | NonFiniteFloatJson; readonly hi: string }
  >
>();

const MultiTupleEnum = b.enum([
  b.unit('None'),
  b.tuple('Pair', b.u16(), b.u64()),
  b.tuple('Mixed', 5, b.u8(), b.str(), b.bool()),
]);
assertType<
  Equal<
    Infer<typeof MultiTupleEnum>,
    | { readonly __kind: 'None' }
    | { readonly __kind: 'Pair'; readonly '0': number; readonly '1': bigint }
    | { readonly __kind: 'Mixed'; readonly '0': number; readonly '1': string; readonly '2': boolean }
  >
>();
assertType<
  Equal<
    InferInput<typeof MultiTupleEnum>,
    | { readonly __kind: 'None' }
    | { readonly __kind: 'Pair'; readonly '0': number; readonly '1': bigint }
    | { readonly __kind: 'Mixed'; readonly '0': number; readonly '1': string; readonly '2': boolean }
  >
>();
assertType<
  Equal<
    InferJson<typeof MultiTupleEnum>,
    | { readonly __kind: 'None' }
    | { readonly __kind: 'Pair'; readonly '0': number; readonly '1': string }
    | { readonly __kind: 'Mixed'; readonly '0': number; readonly '1': string; readonly '2': boolean }
  >
>();
assertType<
  Equal<
    ValueView<typeof MultiTupleEnum>,
    | { readonly __kind: 'None' }
    | { readonly __kind: 'Pair'; readonly '0': number; readonly '1': bigint }
    | { readonly __kind: 'Mixed'; readonly '0': number; readonly '1': string; readonly '2': boolean }
  >
>();

// 3. Structural assignability to @solana/kit Address, Decoder, Encoder, Codec, MemcmpFilter, DataSlice
const _addrCheck = (a: Decoded['authority']): KitAddress => a;
const _decoderCheck: KitDecoder<Decoded> = TestAccount.decoder;
const _encoderCheck: KitEncoder<Input> = TestAccount.encoder;
const _codecCheck: KitCodec<Input, Decoded> = TestAccount.codec;
const _discFilter: GetProgramAccountsMemcmpFilter = TestAccount.memcmp();
const _authFilter: GetProgramAccountsMemcmpFilter = TestAccount.memcmp(
  'authority',
  '11111111111111111111111111111111',
);
const _whereFilters: readonly GetProgramAccountsMemcmpFilter[] = TestAccount.memcmpFilters({
  authority: '11111111111111111111111111111111',
  counter: 7n,
});
const _sliceCheck: KitDataSlice = TestAccount.fixedPrefixDataSlice;
const _limitsOffset: number = TestAccount.fieldOffset('limits');
const _tierOffset: number = TestAccount.fieldOffset('tier');
const _foptOffset: number = TestAccount.fieldOffset('fopt');
const _customOffset: number = TestAccount.fieldOffset('customTag');
const _someCheck: TaggedOption<number> = some(42);
const _noneCheck: TaggedOption<number> = none();

// 4. Sync decodeBlubberAccount / decodeBlubberFixedPrefix overload precision & ClientWithRpc/HasAddress
function kitOverloadChecks(
  encoded: EncodedAccount<'11111111111111111111111111111111'>,
  maybeEncoded: MaybeEncodedAccount<'11111111111111111111111111111111'>,
  client: { readonly rpc: Rpc<GetAccountInfoApi> },
  signerLike: { readonly address: KitAddress<'11111111111111111111111111111111'> },
  prog: KitAddress,
) {
  const full: BlubberAccount<Decoded, '11111111111111111111111111111111'> = decodeBlubberAccount(
    encoded,
    TestAccount,
    { programAddress: prog },
  );
  const maybe: MaybeBlubberAccount<Decoded, '11111111111111111111111111111111'> = decodeBlubberAccount(
    maybeEncoded,
    TestAccount,
    { programAddress: prog },
  );
  const prefix = decodeBlubberFixedPrefix(encoded, TestAccount, { programAddress: prog });
  const _prefixCounter: bigint = prefix.data.counter;
  const _fetched = fetchBlubberAccount(client, signerLike, TestAccount, { programAddress: prog });
  void [full, maybe, _prefixCounter, _fetched];
}
void [
  _addrCheck,
  _decoderCheck,
  _encoderCheck,
  _codecCheck,
  _discFilter,
  _authFilter,
  _whereFilters,
  _sliceCheck,
  _limitsOffset,
  _tierOffset,
  _foptOffset,
  _customOffset,
  _someCheck,
  _noneCheck,
  kitOverloadChecks,
];

// 5. Compile-time negative checks (@ts-expect-error)
function negativeTypeChecks(validInput: Input, rawEntries: readonly (readonly [Uint8Array, bigint])[]) {
  // Strict bigint: number must NOT be accepted for u64 / i128!
  TestAccount.encode({
    ...validInput,
    // @ts-expect-error u64 requires strict bigint, not number
    counter: 42,
  });
  TestAccount.encode({
    ...validInput,
    // @ts-expect-error i128 requires strict bigint, not number
    signedBig: -1,
  });

  // Variable fields MUST be rejected by fieldOffset(), memcmp(), and memcmpFilters()!
  // @ts-expect-error variable field 'note' has no fixed offset
  TestAccount.fieldOffset('note');
  // @ts-expect-error variable field 'balances' cannot be used with memcmp
  TestAccount.memcmp('balances', []);
  // @ts-expect-error variable enum 'state' cannot be used with memcmp
  TestAccount.memcmp('state', { __kind: 'Idle' });
  // @ts-expect-error variable field 'note' cannot be passed to memcmpFilters
  TestAccount.memcmpFilters({ note: 'nope' });

  // Fixed-width schema guards at compile time!
  // @ts-expect-error fixedOption rejects variable-width child b.str()
  b.fixedOption(b.str());
  // @ts-expect-error fixedStruct rejects variable-width field b.str()
  b.fixedStruct({ ok: b.u8(), bad: b.str() });

  // JS Map reference-equality footgun guards at compile time!
  // @ts-expect-error b.bytes(32) cannot use { as: 'map' } (Uint8Array reference equality)
  b.map(b.bytes(32), b.u64(), { as: 'map' });
  // @ts-expect-error mapToJsMap rejects Uint8Array keys
  mapToJsMap(rawEntries);
}
void negativeTypeChecks;

describe('Compile-time type contract', () => {
  it('verified by tsc --noEmit and executes fixed-prefix offsets cleanly', () => {
    assert.equal(TestAccount.fieldOffset('authority'), 12);
    assert.equal(TestAccount.fieldOffset('counter'), 44);
    assert.equal(TestAccount.fieldOffset('signedBig'), 52);
    assert.equal(TestAccount.fieldOffset('limits'), 68);
    assert.equal(TestAccount.fieldOffset('tier'), 71);
    assert.equal(TestAccount.fieldOffset('fopt'), 76);
    assert.equal(TestAccount.fieldOffset('ratio'), 85);
    assert.equal(TestAccount.fieldOffset('customTag'), 93);
    assert.equal(TestAccount.fixedPrefixLen, 97);
    assert.deepEqual(TestAccount.fixedPrefixDataSlice, { offset: 0, length: 97 });
  });
});
