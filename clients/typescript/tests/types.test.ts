import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type {
  Address as KitAddress,
  Codec as KitCodec,
  Decoder as KitDecoder,
  Encoder as KitEncoder,
  GetProgramAccountsMemcmpFilter,
} from '@solana/kit';
import { b, type Infer, type InferInput, type TaggedOption } from '@blubber/client';

type Equal<A, B> =
  (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const assertType = <T extends true>(): void => {
  void (0 as unknown as T);
};

const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
const Tier = b.fixedEnum([b.unit('None', 0), b.tuple('Low', 1, b.u16()), b.tuple('High', 2, b.u32())], {
  padded: true,
});
const State = b.enum([
  b.unit('Idle', 0),
  b.tuple('Count', 1, b.u64()),
  b.variant('Named', 2, { owner: b.address(), note: b.str() }),
]);

const TestAccount = b.account('test:types', {
  authority: b.address(),
  counter: b.u64(),
  signedBig: b.i128(),
  limits: Limits,
  tier: Tier,
  fopt: b.fixedOption(b.u32()),
  topt: b.taggedOption(b.str()),
  note: b.str(),
  raw: b.bytes(4),
  blob: b.byteList(),
  balances: b.map(b.address(), b.u64()),
  state: State,
});

type Decoded = Infer<typeof TestAccount>;
type Input = InferInput<typeof TestAccount>;

// 1. Exact inferred field types
assertType<Equal<Decoded['counter'], bigint>>();
assertType<Equal<Decoded['signedBig'], bigint>>();
assertType<Equal<Decoded['fopt'], number | null>>();
assertType<Equal<Decoded['topt'], TaggedOption<string>>>();
assertType<Equal<Decoded['raw'], Uint8Array>>();
assertType<Equal<Decoded['blob'], Uint8Array>>();
assertType<Equal<Decoded['balances'], readonly (readonly [Decoded['authority'], bigint])[]>>();

// 2. Structural assignability to @solana/kit Address, Decoder, Encoder, Codec, MemcmpFilter
const _addrCheck = (a: Decoded['authority']): KitAddress => a;
const _decoderCheck: KitDecoder<Decoded> = TestAccount.decoder;
const _encoderCheck: KitEncoder<Input> = TestAccount.encoder;
const _codecCheck: KitCodec<Input, Decoded> = TestAccount.codec;
const _discFilter: GetProgramAccountsMemcmpFilter = TestAccount.memcmp();
const _authFilter: GetProgramAccountsMemcmpFilter = TestAccount.memcmp(
  'authority',
  '11111111111111111111111111111111',
);
const _limitsOffset: number = TestAccount.fieldOffset('limits');
const _tierOffset: number = TestAccount.fieldOffset('tier');
const _foptOffset: number = TestAccount.fieldOffset('fopt');
void [_addrCheck, _decoderCheck, _encoderCheck, _codecCheck, _discFilter, _authFilter, _limitsOffset, _tierOffset, _foptOffset];

// 3. Compile-time negative checks (@ts-expect-error)
function negativeTypeChecks(validInput: Input) {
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

  // Variable fields MUST be rejected by fieldOffset() and memcmp()!
  // @ts-expect-error variable field 'note' has no fixed offset
  TestAccount.fieldOffset('note');
  // @ts-expect-error variable field 'balances' cannot be used with memcmp
  TestAccount.memcmp('balances', []);
  // @ts-expect-error variable enum 'state' cannot be used with memcmp
  TestAccount.memcmp('state', { __kind: 'Idle' });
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
  });
});
