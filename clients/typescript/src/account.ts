import * as P from './codec-primitives.js';
import type { Base58EncodedBytes, Base64EncodedBytes, ReadonlyUint8Array } from './codec-primitives.js';
import { computeAccountIdentity, encodeWireDescriptor } from './descriptor.js';
import { BlubberError } from './errors.js';
import { DEFAULT_MAX_DEPTH, struct, type AnySchema, type FieldMap, type InferInput, type StructIn, type StructOut, type StructSchema } from './schema.js';
import { chkDepth, decodeNode, encodeNode, type DecodeOptions, type EncodeOptions } from './wire.js';

export interface AccountOptions { readonly epoch?: number; readonly discriminator?: ReadonlyUint8Array | Uint8Array; readonly maxDepth?: number; }
export interface AccountEncodeOptions extends EncodeOptions { readonly storageLen?: number; }
export interface AccountEnvelope<T> { readonly data: T; readonly discriminator: Uint8Array; readonly usedLen: number; readonly storageLen: number; readonly spareLen: number; }
export type DecodeResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: BlubberError };
export interface ContractExpectation { readonly discriminatorHex: string; readonly minAccountLen?: number; }
export interface MemcmpOptions { readonly encoding?: 'base64' | 'base58'; }
export type Base64MemcmpFilter = { readonly memcmp: { readonly offset: bigint; readonly bytes: Base64EncodedBytes; readonly encoding: 'base64' } };
export type Base58MemcmpFilter = { readonly memcmp: { readonly offset: bigint; readonly bytes: Base58EncodedBytes; readonly encoding: 'base58' } };
export type MemcmpFilter = Base64MemcmpFilter | Base58MemcmpFilter;
export type FixedFieldKeys<F extends FieldMap> = { [K in keyof F & string]: F[K]['fixedWidth'] extends number ? K : never }[keyof F & string];
export interface BlubberDecoder<TTo> { readonly decode: (bytes: ReadonlyUint8Array | Uint8Array, offset?: number) => TTo; readonly read: (bytes: ReadonlyUint8Array | Uint8Array, offset: number) => [TTo, number]; }
export interface BlubberEncoder<TFrom> { readonly encode: (value: TFrom) => ReadonlyUint8Array<ArrayBuffer>; readonly write: (value: TFrom, bytes: Uint8Array, offset: number) => number; readonly getSizeFromValue: (value: TFrom) => number; }
export type BlubberCodec<TFrom, TTo = TFrom> = BlubberDecoder<TTo> & BlubberEncoder<TFrom>;

export interface AccountSchema<Namespace extends string = string, F extends FieldMap = FieldMap> {
  readonly _out?: StructOut<F>; readonly _in?: StructIn<F>;
  readonly namespace: Namespace; readonly epoch: number; readonly schema: StructSchema<F>;
  readonly discriminator: Uint8Array; readonly discriminatorHex: string;
  readonly discriminatorBase58: Base58EncodedBytes; readonly discriminatorBase64: Base64EncodedBytes;
  readonly wireDescriptorBytes: Uint8Array; readonly minAccountLen: number;
  readonly decoder: BlubberDecoder<StructOut<F>>; readonly encoder: BlubberEncoder<StructIn<F>>; readonly codec: BlubberCodec<StructIn<F>, StructOut<F>>;
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): StructOut<F>;
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<StructOut<F>>;
  decodeEnvelope(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): AccountEnvelope<StructOut<F>>;
  encode(value: StructIn<F>, opts?: AccountEncodeOptions): Uint8Array<ArrayBuffer>;
  assertContract(expected: ContractExpectation): this;
  fieldOffset<K extends FixedFieldKeys<F>>(field: K): number;
  memcmp(opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp(opts: { readonly encoding: 'base58' }): Base58MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts?: { readonly encoding?: 'base58' }): Base58MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(fieldOrOpts?: K | MemcmpOptions, value?: InferInput<F[K]>, opts?: MemcmpOptions): MemcmpFilter;
}
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type AnyAccountSchema = AccountSchema<string, any>;
export type RegistryDecoded<A extends AnyAccountSchema> = A extends AccountSchema<infer NS, infer F>
  ? { readonly namespace: NS; readonly data: StructOut<F>; readonly discriminator: Uint8Array; readonly usedLen: number; readonly storageLen: number; readonly spareLen: number }
  : never;
export interface AccountRegistry<A extends readonly AnyAccountSchema[]> {
  readonly accounts: A;
  identify(bytes: ReadonlyUint8Array | Uint8Array): A[number]['namespace'] | null;
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): RegistryDecoded<A[number]>;
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<RegistryDecoded<A[number]>>;
}

const dKey = (b: Uint8Array) => P.readInt(b, 0, 8, false) as bigint;
const tryW = <T>(fn: () => T): DecodeResult<T> => { try { return { ok: true, value: fn() }; } catch (e) { if (e instanceof BlubberError) return { ok: false, error: e }; throw e; } };

export function account<Namespace extends string, F extends FieldMap>(namespace: Namespace, fields: F, opts?: AccountOptions): AccountSchema<Namespace, F> {
  const epoch = opts?.epoch ?? 0, dd = chkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH), root = struct(fields);
  const desc = encodeWireDescriptor(root);
  const disc = opts?.discriminator !== undefined ? P.asU8(opts.discriminator).slice() : computeAccountIdentity(namespace, epoch, desc);
  P.req(disc.length === 8 && disc.some((x) => x));
  const minLen = P.add(12, root.minSize), discHex = P.hex(disc), key = dKey(disc);

  const decodeEnvelope = (inp: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): AccountEnvelope<StructOut<F>> => {
    const md = chkDepth(o?.maxDepth ?? dd), b = P.asU8(inp);
    P.req(b.length >= 12, 'Truncated', 0);
    P.req(dKey(b) === key, 'Discriminator', 0);
    const usedLen = P.r32(b, 8);
    P.req(usedLen >= minLen && usedLen <= b.length, 'UsedLength', 8);
    return { data: decodeNode(root, b.subarray(12, usedLen), 12, md) as StructOut<F>, discriminator: disc.slice(), usedLen, storageLen: b.length, spareLen: b.length - usedLen };
  };
  const decode = (inp: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions) => decodeEnvelope(inp, o).data;
  const encode = (v: StructIn<F>, o?: AccountEncodeOptions): Uint8Array<ArrayBuffer> => {
    const body = encodeNode(root, v, chkDepth(o?.maxDepth ?? dd), o?.strictKeyOrder === true), usedLen = P.add(12, body.length), sl = P.u32(o?.storageLen ?? usedLen);
    P.req(sl >= usedLen, 'Capacity');
    const out = P.u8(sl);
    out.set(disc, 0); P.w32(out, 8, usedLen); out.set(body, 12);
    return out;
  };
  const fieldOffset = <K extends FixedFieldKeys<F>>(f: K): number => {
    const h = root.ff.find(([n]) => n === f);
    return h ? 12 + h[2] : P.fail('InvalidSchema');
  };
  const codec: BlubberCodec<StructIn<F>, StructOut<F>> = {
    decode: (b, o = 0) => codec.read(b, o)[0],
    read: (b, o) => { const u = P.asU8(b); P.req(P.inR(o, 0, u.length), 'InvalidBoundary', o); return [decode(o ? u.subarray(o) : u), u.length]; },
    encode, write: (v, b, o) => { const e = encode(v); P.req(P.inR(o, 0, b.length - e.length), 'Capacity', o); b.set(e, o); return o + e.length; },
    getSizeFromValue: (v) => encode(v).length,
  };
  const api: AccountSchema<Namespace, F> = {
    namespace, epoch, schema: root,
    get discriminator() { return disc.slice(); }, discriminatorHex: discHex, discriminatorBase58: P.b58(disc), discriminatorBase64: P.b64(disc),
    get wireDescriptorBytes() { return desc.slice(); }, minAccountLen: minLen, decoder: codec, encoder: codec, codec,
    decode, tryDecode: (b, o) => tryW(() => decode(b, o)), decodeEnvelope, encode,
    assertContract: (e) => (P.req(e.discriminatorHex.toLowerCase() === discHex && (e.minAccountLen === undefined || e.minAccountLen === minLen)), api),
    fieldOffset,
    memcmp: ((a?: string | MemcmpOptions, v?: unknown, o?: MemcmpOptions): MemcmpFilter => {
      const f = typeof a === 'string', enc = (f ? o : a)?.encoding ?? 'base64';
      return { memcmp: { offset: f ? BigInt(fieldOffset(a as FixedFieldKeys<F>)) : 0n, bytes: (enc === 'base58' ? P.b58 : P.b64)(f ? encodeNode((fields as Record<string, AnySchema>)[a]!, v, dd, false) : disc), encoding: enc } } as MemcmpFilter;
    }) as AccountSchema<Namespace, F>['memcmp'],
  };
  return api;
}

export function registry<const A extends readonly AnyAccountSchema[]>(accounts: A): AccountRegistry<A> {
  const byD = new Map<bigint, AnyAccountSchema>();
  for (const a of accounts) { const k = dKey(a.discriminator); P.req(!byD.has(k)); byD.set(k, a); }
  const find = (b: Uint8Array) => (b.length < 8 ? undefined : byD.get(dKey(b)));
  const decode = (inp: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): RegistryDecoded<A[number]> => {
    const b = P.asU8(inp);
    P.req(b.length >= 8, 'Truncated', 0);
    const a = find(b);
    return a ? ({ namespace: a.namespace, ...a.decodeEnvelope(b, o) } as RegistryDecoded<A[number]>) : P.fail('Discriminator', 0);
  };
  return { accounts, identify: (inp) => (find(P.asU8(inp))?.namespace ?? null) as A[number]['namespace'] | null, decode, tryDecode: (inp, o) => tryW(() => decode(inp, o)) };
}
