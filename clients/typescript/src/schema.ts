import { sha256 } from '@noble/hashes/sha2.js';
import {
  asBytes, checkDepth, chk32, decodeFixedFields, decodeNode, discU64, enc, encodeAccountFrame,
  encodeAccountInto, encodeBase58, encodeBase64, encodeUtf8, HEADER_LEN, getMeta, hasOwn,
  inRange, isObj, isValidDisc, mapGet, mapHas, MAX_DEPTH, META, parseEnvelope, req, sub, toHex,
  U8, viewAccount, viewAccountUnchecked, WIRE_VERSION,
  type AccountEncodeOptions, type AccountEnvelope, type AccountView, type Address, type Base58EncodedBytes,
  type Base64EncodedBytes, type DecodeOptions, type DecodeResult, type EnumMeta, type FixedPrefixDecodeOptions,
  type FixedPrefixEnvelope, type ReadonlyUint8Array, type StructMeta,
} from './core.js';
import { BlubberError, prependErrorPath } from './errors.js';

export declare const TYPE_BRAND: unique symbol;
/** Flattens a mapped object type one level for clean IDE hover tooltips. */
export type Simplify<T> = { [K in keyof T]: T[K] } & {};
/** Explicit Rust-style option representation compatible with `@solana/options`. */
export type TaggedOption<T> = { readonly __option: 'None' } | { readonly __option: 'Some'; readonly value: T };

export const none = <T = never>(): TaggedOption<T> => ({ __option: 'None' });
export const some = <T>(value: T): TaggedOption<T> => ({ __option: 'Some', value });
export const isSome = <T>(o: TaggedOption<T>): o is { readonly __option: 'Some'; readonly value: T } => o.__option === 'Some';
export const isNone = <T>(o: TaggedOption<T>): o is { readonly __option: 'None' } => !isSome(o);
export const unwrapOption = <T>(o: TaggedOption<T>): T | null => (isSome(o) ? o.value : null);

export interface SchemaBase<TOut, TIn = TOut> { readonly [TYPE_BRAND]?: { readonly out: TOut; readonly in: TIn }; readonly fixedWidth: number | null; readonly minSize: number; readonly depth: number; }
export interface UnsignedSchema<T extends number | bigint, W extends 1 | 2 | 4 | 8 | 16 = 1 | 2 | 4 | 8 | 16> extends SchemaBase<T, T> { readonly kind: 'unsigned'; readonly fixedWidth: W; readonly width: W; }
export interface SignedSchema<T extends number | bigint, W extends 1 | 2 | 4 | 8 | 16 = 1 | 2 | 4 | 8 | 16> extends SchemaBase<T, T> { readonly kind: 'signed'; readonly fixedWidth: W; readonly width: W; }
export interface BoolSchema extends SchemaBase<boolean> { readonly kind: 'bool'; readonly fixedWidth: 1; }
export interface F32Schema extends SchemaBase<number> { readonly kind: 'f32'; readonly fixedWidth: 4; }
export interface F64Schema extends SchemaBase<number> { readonly kind: 'f64'; readonly fixedWidth: 8; }
export interface AddressSchema extends SchemaBase<Address, string | ReadonlyUint8Array | Uint8Array> { readonly kind: 'address'; readonly fixedWidth: 32; }
export interface StrSchema extends SchemaBase<string> { readonly kind: 'str'; readonly fixedWidth: null; }
export interface ArraySchema<T extends AnyFixedSchema = AnyFixedSchema> extends SchemaBase<readonly Infer<T>[], T extends UnsignedSchema<number, 1> ? readonly number[] | ReadonlyUint8Array | Uint8Array : readonly InferInput<T>[]> { readonly kind: 'array'; readonly fixedWidth: number; readonly len: number; readonly elem: T; }
export interface NewtypeSchema<R extends AnyFixedSchema = AnyFixedSchema> extends SchemaBase<Infer<R>, InferInput<R>> { readonly kind: 'newtype'; readonly fixedWidth: number; readonly wireName: string; readonly epoch: number; readonly repr: R; }
export interface OptionSchema<T extends AnySchema, Tagged extends boolean = false> extends SchemaBase<Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null, Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null> { readonly kind: 'option'; readonly fixedWidth: null; readonly child: T; readonly tagged: Tagged; }
export interface FixedOptionSchema<T extends AnyFixedSchema, Tagged extends boolean = false> extends SchemaBase<Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null, Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null> { readonly kind: 'fixedOption'; readonly fixedWidth: number; readonly child: T; readonly tagged: Tagged; }
export interface FlatListSchema<T extends AnySchema> extends SchemaBase<readonly Infer<T>[], T extends UnsignedSchema<number, 1> ? readonly number[] | ReadonlyUint8Array | Uint8Array : readonly InferInput<T>[]> { readonly kind: 'flatList'; readonly fixedWidth: null; readonly elem: T; }
export interface ChunkedListSchema<T extends AnySchema> extends SchemaBase<readonly Infer<T>[], readonly InferInput<T>[]> { readonly kind: 'chunkedList'; readonly fixedWidth: null; readonly blockSize: number; readonly elem: T; }

export type MapMode = 'entries' | 'map';
export type SetMode = 'values' | 'set';
export type PrimitiveKeySchema = UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> | BoolSchema | AddressSchema | StrSchema;
export type AnyFixedKeySchema = UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> | BoolSchema | AddressSchema | ArraySchema<any> | NewtypeSchema<any>;
export type AnyKeySchema = AnyFixedKeySchema | StrSchema;

export interface FlatMapSchema<K extends AnyFixedKeySchema, V extends AnySchema, Mode extends MapMode = 'entries'> extends SchemaBase<Mode extends 'map' ? ReadonlyMap<Infer<K>, Infer<V>> : readonly (readonly [Infer<K>, Infer<V>])[], Iterable<readonly [InferInput<K>, InferInput<V>]>> {
  readonly kind: 'flatMap'; readonly fixedWidth: null; readonly key: K; readonly value: V; readonly as: Mode;
  get(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): Infer<V> | undefined;
  has(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): boolean;
}
export interface PagedMapSchema<K extends AnyKeySchema, V extends AnySchema, Mode extends MapMode = 'entries'> extends SchemaBase<Mode extends 'map' ? ReadonlyMap<Infer<K>, Infer<V>> : readonly (readonly [Infer<K>, Infer<V>])[], Iterable<readonly [InferInput<K>, InferInput<V>]>> {
  readonly kind: 'pagedMap'; readonly fixedWidth: null; readonly pageSize: number; readonly key: K; readonly value: V; readonly as: Mode;
  get(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): Infer<V> | undefined;
  has(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): boolean;
}
export interface FlatSetSchema<K extends AnyFixedKeySchema, Mode extends SetMode = 'values'> extends SchemaBase<Mode extends 'set' ? ReadonlySet<Infer<K>> : readonly Infer<K>[], Iterable<InferInput<K>>> { readonly kind: 'flatSet'; readonly fixedWidth: null; readonly key: K; readonly as: Mode; }
export interface PagedSetSchema<K extends AnyKeySchema, Mode extends SetMode = 'values'> extends SchemaBase<Mode extends 'set' ? ReadonlySet<Infer<K>> : readonly Infer<K>[], Iterable<InferInput<K>>> { readonly kind: 'pagedSet'; readonly fixedWidth: null; readonly pageSize: number; readonly key: K; readonly as: Mode; }

export type FieldMap = Readonly<Record<string, AnySchema>>;
export type FixedFieldMap = Readonly<Record<string, AnyFixedSchema>>;
export type StructOut<F extends FieldMap> = Simplify<{ readonly [K in keyof F]: Infer<F[K]> }>;
export type StructIn<F extends FieldMap> = Simplify<{ readonly [K in keyof F]: InferInput<F[K]> }>;
export type AllFixed<F extends FieldMap> = { [K in keyof F]: F[K]['fixedWidth'] extends number ? true : false }[keyof F] extends true ? true : false;
export interface StructOptions<F extends FieldMap = FieldMap> { readonly wireNames?: Partial<Readonly<Record<keyof F & string, string>>>; }
export interface StructSchema<F extends FieldMap = FieldMap, Fixed extends boolean = boolean> extends SchemaBase<StructOut<F>, StructIn<F>> { readonly kind: 'struct'; readonly fixedWidth: Fixed extends true ? number : number | null; readonly fields: F; readonly wireNames: Readonly<Record<string, string>>; }

export interface VariantDef<N extends string, TOut, TIn, TSchema = unknown> { readonly [TYPE_BRAND]?: { readonly out: TOut; readonly in: TIn; readonly variant: TSchema }; readonly name: N; readonly wireName?: string; readonly tag?: number; readonly payload?: AnySchema; readonly key?: string; }
export interface ResolvedVariantDef<N extends string = string, TOut = unknown, TIn = unknown> extends VariantDef<N, TOut, TIn> { readonly tag: number; readonly wireName: string; }
export type UnitVariant<N extends string> = VariantDef<N, { readonly __kind: N }, { readonly __kind: N }, null>;
export type TupleVariant<N extends string, P extends AnySchema> = VariantDef<N, { readonly __kind: N; readonly value: Infer<P> }, { readonly __kind: N; readonly value: InferInput<P> }, readonly ['value', P]>;
export type TupleFields<P extends readonly AnySchema[]> = { readonly [K in keyof P as K extends `${number}` ? K : never]: P[K] extends AnySchema ? P[K] : never };
export type MultiTupleVariant<N extends string, P extends readonly AnySchema[]> = VariantDef<N, Simplify<{ readonly __kind: N } & StructOut<TupleFields<P>>>, Simplify<{ readonly __kind: N } & StructIn<TupleFields<P>>>, TupleFields<P>>;
export type NamedVariant<N extends string, F extends FieldMap> = VariantDef<N, Simplify<{ readonly __kind: N } & StructOut<F>>, Simplify<{ readonly __kind: N } & StructIn<F>>, F>;
export type AnyVariant = VariantDef<string, unknown, unknown, unknown>;
export type VariantOut<V> = V extends { readonly [TYPE_BRAND]?: { readonly out: infer O } } ? O : never;
export type VariantIn<V> = V extends { readonly [TYPE_BRAND]?: { readonly in: infer I } } ? I : never;
export interface EnumOptions { readonly padded?: boolean; readonly wireNames?: Readonly<Record<string, string>>; }
export interface EnumSchema<V extends readonly AnyVariant[] = readonly AnyVariant[], Fixed extends boolean = boolean> { readonly [TYPE_BRAND]?: { readonly out: VariantOut<V[number]>; readonly in: VariantIn<V[number]>; readonly variants: V }; readonly kind: 'enum'; readonly fixedWidth: Fixed extends true ? number : null; readonly minSize: number; readonly depth: number; readonly rule: 1 | 2 | 3; readonly variants: readonly ResolvedVariantDef[]; }

export type AnySchema =
  | UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint>
  | BoolSchema | F32Schema | F64Schema | AddressSchema | StrSchema | ArraySchema<any> | NewtypeSchema<any>
  | OptionSchema<AnySchema, boolean> | FixedOptionSchema<AnyFixedSchema, boolean>
  | FlatListSchema<AnySchema> | ChunkedListSchema<AnySchema>
  | FlatMapSchema<AnyFixedKeySchema, AnySchema, MapMode> | PagedMapSchema<AnyKeySchema, AnySchema, MapMode>
  | FlatSetSchema<AnyFixedKeySchema, SetMode> | PagedSetSchema<AnyKeySchema, SetMode>
  | StructSchema<FieldMap> | EnumSchema<readonly AnyVariant[]>;
export type AnyFixedSchema = AnySchema & { readonly fixedWidth: number };
export type Schema<TOut = unknown, TIn = TOut> = SchemaBase<TOut, TIn>;
export type Infer<S> = S extends { readonly [TYPE_BRAND]?: { readonly out: infer O } } ? O : never;
export type InferInput<S> = S extends { readonly [TYPE_BRAND]?: { readonly in: infer I } } ? I : never;
export type FixedFieldKeys<F extends FieldMap> = { [K in keyof F & string]: F[K]['fixedWidth'] extends number ? K : never }[keyof F & string];
export type FixedFieldsOut<F extends FieldMap> = Simplify<{ readonly [K in FixedFieldKeys<F>]: Infer<F[K]> }>;
export type FixedFieldsIn<F extends FieldMap> = Simplify<{ readonly [K in FixedFieldKeys<F>]: InferInput<F[K]> }>;

export interface AccountOptions<F extends FieldMap = FieldMap> extends StructOptions<F> { readonly epoch?: number; readonly discriminator?: ReadonlyUint8Array | Uint8Array; readonly maxDepth?: number; }
export interface ContractExpectation { readonly discriminatorHex: string; readonly minAccountLen?: number; readonly fixedPrefixLen?: number; }
export interface MemcmpOptions { readonly encoding?: 'base64' | 'base58'; }
export interface DataSlice { readonly offset: number; readonly length: number; }
export type Base64MemcmpFilter = { readonly memcmp: { readonly offset: bigint; readonly bytes: Base64EncodedBytes; readonly encoding: 'base64' } };
export type Base58MemcmpFilter = { readonly memcmp: { readonly offset: bigint; readonly bytes: Base58EncodedBytes; readonly encoding: 'base58' } };
export type MemcmpFilter = Base64MemcmpFilter | Base58MemcmpFilter;
export interface BlubberDecoder<TTo> { readonly decode: (bytes: ReadonlyUint8Array | Uint8Array, offset?: number) => TTo; readonly read: (bytes: ReadonlyUint8Array | Uint8Array, offset: number) => [TTo, number]; }
export interface BlubberEncoder<TFrom> { readonly encode: (value: TFrom) => ReadonlyUint8Array<ArrayBuffer>; readonly write: (value: TFrom, bytes: Uint8Array, offset: number) => number; readonly getSizeFromValue: (value: TFrom) => number; }
export type BlubberCodec<TFrom, TTo = TFrom> = BlubberDecoder<TTo> & BlubberEncoder<TFrom>;

/** Full Blubber account schema handle returned by `b.account(namespace, fields, opts?)`. */
export interface AccountSchema<Namespace extends string = string, F extends FieldMap = FieldMap> {
  readonly [TYPE_BRAND]?: { readonly out: StructOut<F>; readonly in: StructIn<F> };
  readonly namespace: Namespace; readonly epoch: number; readonly maxDepth: number; readonly schema: StructSchema<F>;
  readonly discriminator: Uint8Array; readonly discriminatorHex: string; readonly discriminatorBase58: Base58EncodedBytes; readonly discriminatorBase64: Base64EncodedBytes;
  readonly wireDescriptorBytes: Uint8Array; readonly minAccountLen: number; readonly fixedPrefixLen: number; readonly fixedPrefixDataSlice: DataSlice;
  readonly decoder: BlubberDecoder<StructOut<F>>; readonly encoder: BlubberEncoder<StructIn<F>>; readonly codec: BlubberCodec<StructIn<F>, StructOut<F>>;
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): StructOut<F>;
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<StructOut<F>>;
  decodeEnvelope(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): AccountEnvelope<StructOut<F>>;
  tryDecodeEnvelope(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<AccountEnvelope<StructOut<F>>>;
  decodeFixedPrefix(bytes: ReadonlyUint8Array | Uint8Array, opts?: FixedPrefixDecodeOptions): FixedPrefixEnvelope<FixedFieldsOut<F>>;
  encode(value: StructIn<F>, opts?: AccountEncodeOptions): Uint8Array<ArrayBuffer>;
  encodeInto(value: StructIn<F>, target: Uint8Array, offset?: number, opts?: AccountEncodeOptions): number;
  view(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): AccountView<F>;
  viewUnchecked(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): AccountView<F>;
  assertContract(expected: ContractExpectation): this;
  fieldOffset<K extends FixedFieldKeys<F>>(field: K): number;
  memcmp(opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp(opts: { readonly encoding: 'base58' }): Base58MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts: { readonly encoding: 'base58' }): Base58MemcmpFilter;
  memcmpFilters(whereOrOpts?: Partial<FixedFieldsIn<F>> | { readonly where?: Partial<FixedFieldsIn<F>>; readonly encoding?: 'base64' | 'base58' }, opts?: MemcmpOptions): readonly MemcmpFilter[];
}

export type AnyAccountSchema = AccountSchema<string, any>;
export type RegistryDecoded<A extends AnyAccountSchema> = A extends AccountSchema<infer NS, infer F> ? Simplify<{ readonly namespace: NS; readonly data: StructOut<F>; readonly discriminator: Uint8Array; readonly usedLen: number; readonly storageLen: number; readonly spareLen: number; readonly editGen: number }> : never;
export type RegistryViewed<A extends AnyAccountSchema> = A extends AccountSchema<infer NS, infer F> ? Simplify<{ readonly namespace: NS; readonly view: AccountView<F> }> : never;
export interface AccountRegistry<A extends readonly AnyAccountSchema[]> {
  readonly accounts: A;
  identify(bytes: ReadonlyUint8Array | Uint8Array): A[number]['namespace'] | null;
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): RegistryDecoded<A[number]>;
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<RegistryDecoded<A[number]>>;
  view(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): RegistryViewed<A[number]>;
  viewUnchecked(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): RegistryViewed<A[number]>;
}

// --- account identity Canonical WireDescriptor Encoder (Tags 1..=14) & SHA-256 ---

const pN = (o: number[], v: number, n = 4): void => { chk32(v); for (; n--; v >>>= 8) o.push(v & 255); };
const pLP = (o: number[], b: ArrayLike<number>): void => { pN(o, b.length); for (let i = 0; i < b.length; i++) o.push(b[i]!); };
const pStr = (o: number[], s: string): void => { const b = encodeUtf8(s); req(b.length); pLP(o, b); };

function encodeDescNode(s: any): number[] {
  const t = s.t as number, r = s.r as number, o = [t];
  if (t <= 2) return o.push(s.width), o;
  if (t <= 5 || t >= 13) return o;
  if (t === 6) return o.push(r), pLP(o, encodeDescNode(s.child)), o;
  if (t === 7) return o.push(r), r === 2 && pN(o, s.blockSize, 2), pLP(o, encodeDescNode(s.elem)), o;
  if (t === 8) { o.push(r); if (r === 2 || r === 4) pN(o, s.pageSize, 2); pLP(o, encodeDescNode(s.key)); if (r <= 2) pLP(o, encodeDescNode(s.value)); return o; }
  if (t === 9) {
    const [, , fb] = getMeta<StructMeta>(s), es = Object.entries(s.fields as FieldMap);
    pN(o, fb); pN(o, es.length, 2);
    for (let i = 0, off = 0, ord = 0; i < es.length; i++) {
      const [n, fs] = es[i]!, fw = fs.fixedWidth;
      o.push(fw !== null ? 0 : 1); pN(o, fw !== null ? (off += fw) - fw : ord++);
      pStr(o, s.wireNames[n] ?? n); pLP(o, encodeDescNode(fs));
    }
    return o;
  }
  if (t === 10) return pStr(o, s.wireName), pN(o, s.epoch), pLP(o, encodeDescNode(s.repr)), o;
  if (t === 11) {
    o.push(r); pN(o, s.variants.length, 2);
    for (const v of s.variants as ResolvedVariantDef[]) { o.push(v.tag); pStr(o, v.wireName); o.push(v.payload ? 1 : 0); if (v.payload) pLP(o, encodeDescNode(v.payload)); }
    return o;
  }
  return pN(o, s.len), pLP(o, encodeDescNode(s.elem)), o;
}

/** Encode any schema into canonical WireDescriptor bytes. */
export const encodeWireDescriptor = (schema: AnySchema): Uint8Array => U8(encodeDescNode(schema));
/** Compute the SHA-256 identity preimage for an account schema. */
export function identityPreimage(ns: string, epoch: number, descBytes: Uint8Array): Uint8Array {
  const p = [...encodeUtf8('blubber\0schema\0v2\0')];
  pN(p, WIRE_VERSION); pStr(p, ns); pN(p, epoch); pLP(p, descBytes);
  return U8(p);
}
/** Compute the 8-byte SHA-256 account discriminator (rejecting `[0x00; 8]` and `[0xFF; 8]`). */
export function computeAccountIdentity(ns: string, epoch: number, descBytes: Uint8Array): Uint8Array {
  const disc = sha256(identityPreimage(ns, epoch, descBytes)).slice(0, 8);
  return req(isValidDisc(disc)), disc;
}

// --- Schema Builders (with canonical `t: 1..14` & `r: 1..4` tags) ---

const isFixedKey = (s: any): boolean => s.t <= 4 || (s.t === 10 && isFixedKey(s.repr)) || (s.t === 12 && isFixedKey(s.elem));
const mk = <S>(t: number, kind: string, fw: number | null, ms: number, d: number, extra?: object): S =>
  (req(d <= MAX_DEPTH, 'DepthExceeded'), { t, kind, fixedWidth: fw, minSize: ms, depth: d, ...extra } as S);
const mkOpt = <S>(fx: boolean, child: AnySchema, tagged: boolean): S => {
  const cw = child.fixedWidth;
  req((!fx || (cw !== null && cw > 0)) && (tagged || (child as any).t !== 6 || (child as any).tagged));
  const w = fx ? chk32(1 + cw!) : null;
  return mk(6, fx ? 'fixedOption' : 'option', w, w ?? 1, child.depth + 1, { r: fx ? 2 : 1, child, tagged });
};

export function struct<F extends FieldMap>(fields: F, opts?: StructOptions<F>): StructSchema<F, AllFixed<F>> {
  const es = Object.entries(fields);
  req(inRange(es.length, 1, 0xffff) && !hasOwn(fields, '__proto__'));
  const ff: [string, AnySchema, number][] = [], vf: [string, AnySchema][] = [], byName = new Map<string, readonly [AnySchema, number, boolean]>(), wireNames: Record<string, string> = {};
  let fb = 0, vmin = 0, md = 0;
  for (const [n, fs] of es) {
    const wn = opts?.wireNames?.[n] ?? n, fw = fs.fixedWidth;
    req(wn.length); wireNames[n] = wn; md = Math.max(md, fs.depth);
    if (fw !== null) { ff.push([n, fs, fb]); byName.set(n, [fs, fb, true]); fb = chk32(fb + fw); }
    else { byName.set(n, [fs, vf.length, false]); vf.push([n, fs]); vmin = chk32(vmin + fs.minSize); }
  }
  const nv = vf.length, ms = chk32(chk32(fb + (nv > 1 ? (nv - 1) * 4 : 0)) + vmin);
  if (!nv) req(fb > 0);
  return mk(9, 'struct', nv ? null : fb, ms, md + 1, { fields, wireNames, [META]: [ff, vf, fb, byName] as StructMeta });
}

function buildEnum<const V extends readonly AnyVariant[], Fixed extends boolean>(variants: V, fx: Fixed, opts?: EnumOptions): EnumSchema<V, Fixed> {
  const padded = !!opts?.padded;
  req(inRange(variants.length, 1, 256));
  let next = 0;
  const sorted: ResolvedVariantDef[] = variants.map((v) => {
    const tag = v.tag ?? next, wn = opts?.wireNames?.[v.name] ?? v.wireName ?? v.name;
    req(inRange(tag, 0, 255) && wn.length); next = tag + 1;
    return { ...v, tag, wireName: wn };
  }).sort((a, b) => a.tag - b.tag);
  const byTag: ResolvedVariantDef[] = [], byName = new Map<string, ResolvedVariantDef>();
  let md = 0, ms = Infinity, lo = Infinity, hi = -1;
  for (const v of sorted) {
    req(!byTag[v.tag] && !byName.has(v.name)); byTag[v.tag] = v; byName.set(v.name, v);
    const p = v.payload; if (p) md = Math.max(md, p.depth);
    ms = Math.min(ms, p ? chk32(1 + p.minSize) : 1);
    if (fx) { const pw = p ? p.fixedWidth : 0; req(pw !== null && (!p || pw > 0)); lo = Math.min(lo, pw); hi = Math.max(hi, pw); }
  }
  const total = fx ? chk32(1 + hi) : null, rule = (fx ? (padded ? 3 : 2) : 1) as 1 | 2 | 3;
  if (fx) req(total! <= 128 && (lo < hi) === padded);
  return mk(11, 'enum', total, total ?? ms, md + 1, { r: rule, rule, variants: sorted, [META]: [byTag, byName] as EnumMeta });
}

const tryFn = <A extends readonly unknown[], R>(fn: (...a: A) => R) => (...a: A): DecodeResult<R> => {
  try { return { ok: true, value: fn(...a) }; } catch (e) { if (e instanceof BlubberError) return { ok: false, error: e }; throw e; }
};

/** Define a Blubber account schema with a 16-byte header and SHA-256 discriminator. */
export function account<Namespace extends string, F extends FieldMap>(namespace: Namespace, fields: F, opts?: AccountOptions<F>): AccountSchema<Namespace, F> {
  const epoch = chk32(opts?.epoch ?? 0), dDepth = checkDepth(opts?.maxDepth ?? MAX_DEPTH), root = struct(fields, opts);
  const [ff, , fb, byName] = getMeta<StructMeta>(root), descBytes = encodeWireDescriptor(root);
  const disc = opts?.discriminator ? asBytes(opts.discriminator).slice() : computeAccountIdentity(namespace, epoch, descBytes);
  req(isValidDisc(disc));
  const minLen = chk32(HEADER_LEN + root.minSize), sliceLen = chk32(HEADER_LEN + fb), discHex = toHex(disc);

  const parse = (input: ReadonlyUint8Array | Uint8Array, dopts: FixedPrefixDecodeOptions | undefined, pfx: boolean): any => {
    const md = checkDepth(dopts?.maxDepth ?? dDepth, root.depth), bytes = asBytes(input).slice(); chk32(bytes.length);
    const sl = pfx ? (dopts?.storageLen ?? null) : bytes.length;
    if (sl !== null) req(chk32(sl) >= bytes.length, 'InvalidBoundary');
    const h = parseEnvelope(bytes, disc, minLen, root.fixedWidth !== null, sl);
    const data = pfx
      ? (req(bytes.length >= sliceLen, 'Truncated', HEADER_LEN), ff.length ? decodeFixedFields(ff, bytes, HEADER_LEN, HEADER_LEN, md - 1) : (req(md > 1, 'DepthExceeded'), {}))
      : decodeNode(root, sub(bytes, HEADER_LEN, h.usedLen), HEADER_LEN, md);
    return { data, discriminator: disc.slice(), usedLen: h.usedLen, storageLen: sl, spareLen: sl === null ? null : sl - h.usedLen, editGen: h.editGen };
  };
  const decodeEnvelope = (b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions) => parse(b, o, false);
  const decode = (b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions) => decodeEnvelope(b, o).data;
  const mkF = (off: number, b: Uint8Array, e: 'base64' | 'base58' = 'base64'): MemcmpFilter => (
    req(b.length <= 128, 'InvalidBoundary'), { memcmp: { offset: BigInt(off), bytes: (e === 'base58' ? encodeBase58 : encodeBase64)(b), encoding: e } } as MemcmpFilter
  );
  const encF = (f: string, v: unknown): readonly [number, Uint8Array] => { const h = byName.get(f); req(h?.[2]); try { return [HEADER_LEN + h[1], enc(h[0], v, dDepth, false)]; } catch (e) { prependErrorPath(e, f); } };
  const codec: BlubberCodec<StructIn<F>, StructOut<F>> = {
    decode: (b, o = 0) => codec.read(b, o)[0],
    read: (b, o) => { const r = asBytes(b); return req(inRange(o, 0, r.length), 'InvalidBoundary', o), [decode(sub(r, o)), r.length]; },
    encode: (v) => encodeAccountFrame(api, v), write: (v, b, o) => encodeAccountInto(api, v, b, o), getSizeFromValue: (v) => encodeAccountFrame(api, v).length,
  };
  const api: AccountSchema<Namespace, F> = {
    namespace, epoch, maxDepth: dDepth, schema: root,
    get discriminator() { return disc.slice(); }, discriminatorHex: discHex,
    discriminatorBase58: encodeBase58(disc), discriminatorBase64: encodeBase64(disc),
    get wireDescriptorBytes() { return descBytes.slice(); },
    minAccountLen: minLen, fixedPrefixLen: fb, fixedPrefixDataSlice: { offset: 0, length: sliceLen },
    decoder: codec, encoder: codec, codec, decode, tryDecode: tryFn(decode), decodeEnvelope, tryDecodeEnvelope: tryFn(decodeEnvelope),
    decodeFixedPrefix: (b, o) => parse(b, o, true),
    encode: (v, o) => encodeAccountFrame(api, v, o), encodeInto: (v, t, o = 0, eo) => encodeAccountInto(api, v, t, o, eo),
    view: (b, o) => viewAccount(api, b, o), viewUnchecked: (b, o) => viewAccountUnchecked(api, b, o),
    assertContract: (c) => (req(c.discriminatorHex.toLowerCase() === discHex && (c.minAccountLen ?? minLen) === minLen && (c.fixedPrefixLen ?? fb) === fb), api),
    fieldOffset: (f) => { const h = byName.get(f); req(h?.[2]); return HEADER_LEN + h[1]; },
    memcmp: ((a?: string | MemcmpOptions, v?: unknown, o?: MemcmpOptions) =>
      typeof a === 'string' ? mkF(...encF(a, v), o?.encoding) : mkF(0, disc, a?.encoding)) as AccountSchema<Namespace, F>['memcmp'],
    memcmpFilters: (wOrO, fo) => {
      const wr = isObj(wOrO) && ((!byName.get('where')?.[2] && hasOwn(wOrO, 'where')) || (!byName.get('encoding')?.[2] && hasOwn(wOrO, 'encoding')));
      const w = (wr ? (wOrO as any).where : wOrO) as Record<string, unknown> | undefined;
      const e = ((wr ? (wOrO as any).encoding : 0) || fo?.encoding) as 'base64' | 'base58' | undefined;
      if (e !== undefined) req(e === 'base64' || e === 'base58');
      const out: MemcmpFilter[] = [mkF(0, disc, e)];
      if (w) {
        const sp = Object.entries(w).filter(([, v]) => v !== undefined).map(([k, v]) => encF(k, v)).sort((a, b) => a[0] - b[0]);
        for (let i = 0; i < sp.length; ) {
          const [st, first] = sp[i++]!, buf = [...first];
          while (sp[i] && sp[i]![0] === st + buf.length && buf.length + sp[i]![1].length <= 128) buf.push(...sp[i++]![1]);
          for (let off = 0; off < buf.length; off += 128) out.push(mkF(st + off, U8(buf.slice(off, off + 128)), e));
        }
      }
      return out;
    },
  };
  return api;
}

/** Build a multi-account discriminator dispatch registry (`b.registry([AccountA, AccountB])`). */
export function registry<const A extends readonly AnyAccountSchema[]>(accounts: A): AccountRegistry<A> {
  const byDisc = new Map<bigint, AnyAccountSchema>();
  for (const a of accounts) { const k = discU64(a.discriminator); req(!byDisc.has(k)); byDisc.set(k, a); }
  const find = (b: Uint8Array) => (b.length < 8 ? undefined : byDisc.get(discU64(b)));
  const run = <R>(input: ReadonlyUint8Array | Uint8Array, fn: (a: AnyAccountSchema, b: Uint8Array) => R): R => {
    const b = asBytes(input); req(b.length >= HEADER_LEN, 'Truncated', 0);
    req(discU64(b) !== 0xffff_ffff_ffff_ffffn, 'Closed', 0);
    const a = find(b); return req(a, 'Discriminator', 0), fn(a, b);
  };
  const decode = (input: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): RegistryDecoded<A[number]> =>
    run(input, (a, b) => ({ namespace: a.namespace, ...a.decodeEnvelope(b, o) }) as RegistryDecoded<A[number]>);
  return {
    accounts, identify: (input) => (find(asBytes(input))?.namespace ?? null) as A[number]['namespace'] | null, decode, tryDecode: tryFn(decode),
    view: (input, o) => run(input, (a, b) => ({ namespace: a.namespace, view: a.view(b, o) }) as RegistryViewed<A[number]>),
    viewUnchecked: (input, o) => run(input, (a, b) => ({ namespace: a.namespace, view: a.viewUnchecked(b, o) }) as RegistryViewed<A[number]>),
  };
}

export const mapToJsMap = <K extends string | number | bigint | boolean, V>(entries: readonly (readonly [K, V])[]): ReadonlyMap<K, V> => new Map(entries);

const prims = /* @__PURE__ */ (() => {
  const m: Record<string, () => any> = {};
  const reg = (k: string, t: number, kind: string, fw: number | null, extra?: object) => { const n = mk(t, kind, fw, fw ?? 0, 1, extra); m[k] = () => n; };
  for (const w of [1, 2, 4, 8, 16] as const) { reg(`u${w * 8}`, 1, 'unsigned', w, { width: w }); reg(`i${w * 8}`, 2, 'signed', w, { width: w }); }
  for (const [k, t, fw] of [['bool', 3, 1], ['address', 4, 32], ['str', 5, null], ['f32', 13, 4], ['f64', 14, 8]] as const) reg(k, t, k, fw);
  return m as {
    readonly u8: () => UnsignedSchema<number, 1>; readonly u16: () => UnsignedSchema<number, 2>; readonly u32: () => UnsignedSchema<number, 4>;
    readonly u64: () => UnsignedSchema<bigint, 8>; readonly u128: () => UnsignedSchema<bigint, 16>;
    readonly i8: () => SignedSchema<number, 1>; readonly i16: () => SignedSchema<number, 2>; readonly i32: () => SignedSchema<number, 4>;
    readonly i64: () => SignedSchema<bigint, 8>; readonly i128: () => SignedSchema<bigint, 16>;
    readonly bool: () => BoolSchema; readonly address: () => AddressSchema; readonly str: () => StrSchema;
    readonly f32: () => F32Schema; readonly f64: () => F64Schema;
  };
})();

const mkAssoc = (r: 1 | 2 | 3 | 4, key: AnyKeySchema, val: AnySchema | null, o?: any): any => {
  const paged = r === 2 || r === 4, isSet = r >= 3;
  req(paged ? (key as any).t === 5 || isFixedKey(key) : isFixedKey(key));
  const ps = paged ? (typeof o === 'number' ? o : (o?.pageSize ?? 2048)) : 0;
  if (paged) req(inRange(ps, 64, 4096));
  const base = { r, ...(paged ? { pageSize: ps } : {}), key, as: (typeof o === 'object' ? o?.as : undefined) ?? (isSet ? 'values' : 'entries') };
  return mk(8, (['', 'flatMap', 'pagedMap', 'flatSet', 'pagedSet'] as const)[r], null, 4, (val ? Math.max(key.depth, val.depth) : key.depth) + 1,
    isSet ? base : { ...base, value: val, get: (e: any, k: any) => mapGet(e, k, key), has: (e: any, k: any) => mapHas(e, k, key) });
};
const flatList = <T extends AnySchema>(elem: T): FlatListSchema<T> => mk(7, 'flatList', null, 4, elem.depth + 1, { r: 1, elem });
const pagedMap = ((k: any, v: any, o?: any) => mkAssoc(2, k, v, o)) as {
  <K extends AnyKeySchema, V extends AnySchema>(k: K, v: V, o?: number | { readonly pageSize?: number; readonly as?: 'entries' }): PagedMapSchema<K, V, 'entries'>;
  <K extends PrimitiveKeySchema, V extends AnySchema>(k: K, v: V, o: { readonly pageSize?: number; readonly as: 'map' }): PagedMapSchema<K, V, 'map'>;
};
const pagedSet = ((k: any, o?: any) => mkAssoc(4, k, null, o)) as {
  <K extends AnyKeySchema>(k: K, o?: number | { readonly pageSize?: number; readonly as?: 'values' }): PagedSetSchema<K, 'values'>;
  <K extends PrimitiveKeySchema>(k: K, o: { readonly pageSize?: number; readonly as: 'set' }): PagedSetSchema<K, 'set'>;
};
const mkVar = (name: string, a: any, rest: any[], named: boolean): any => {
  const tag = typeof a === 'number' ? a : undefined, ps: any[] = tag === undefined ? [a, ...rest] : rest;
  let payload: any, key: string | undefined;
  if (named) { const f = ps[0]; req(ps.length >= 1 && ps.length <= 2 && isObj(f) && !hasOwn(f, '__kind') && !hasOwn(f, '__proto__')); payload = struct(f as FieldMap, ps[1]); }
  else { req(ps.length > 0 && ps.every(isObj)); payload = ps.length > 1 ? struct(Object.fromEntries(ps.entries()) as unknown as FieldMap) : ps[0]; if (ps.length === 1) key = 'value'; }
  return { name, ...(tag !== undefined ? { tag } : {}), payload, ...(key ? { key } : {}) };
};

/** Blubber schema & account builder namespace (`b.*`). */
export const b = {
  ...prims,
  array: <T extends AnyFixedSchema>(elem: T, len: number): ArraySchema<T> => { req(elem.fixedWidth !== null && elem.fixedWidth > 0 && inRange(len, 1)); const tot = chk32(len * elem.fixedWidth); return mk(12, 'array', tot, tot, elem.depth + 1, { len, elem }); },
  newtype: <R extends AnyFixedSchema>(wireName: string, repr: R, ep?: number | { readonly epoch?: number }): NewtypeSchema<R> => {
    const epoch = chk32(typeof ep === 'number' ? ep : (ep?.epoch ?? 0));
    req(wireName.length > 0 && repr.fixedWidth !== null && repr.fixedWidth > 0);
    return mk(10, 'newtype', repr.fixedWidth, repr.fixedWidth, repr.depth + 1, { wireName, epoch, repr });
  },
  option: (<T extends AnySchema>(c: T, o?: { readonly tagged?: boolean }) => mkOpt(false, c, !!o?.tagged)) as {
    <T extends AnySchema>(c: T, o?: { readonly tagged?: false }): OptionSchema<T, false>;
    <T extends AnySchema>(c: T, o: { readonly tagged: true }): OptionSchema<T, true>;
  },
  taggedOption: <T extends AnySchema>(c: T): OptionSchema<T, true> => mkOpt(false, c, true),
  fixedOption: (<T extends AnyFixedSchema>(c: T, o?: { readonly tagged?: boolean }) => mkOpt(true, c, !!o?.tagged)) as {
    <T extends AnyFixedSchema>(c: T, o?: { readonly tagged?: false }): FixedOptionSchema<T, false>;
    <T extends AnyFixedSchema>(c: T, o: { readonly tagged: true }): FixedOptionSchema<T, true>;
  },
  flatList, list: flatList,
  chunkedList: <T extends AnySchema>(elem: T, blockSize = 32): ChunkedListSchema<T> => (req(inRange(blockSize, 1, 0x7fff)), mk(7, 'chunkedList', null, 4, elem.depth + 1, { r: 2, blockSize, elem })),
  flatMap: ((k: any, v: any, o?: any) => mkAssoc(1, k, v, o)) as {
    <K extends AnyFixedKeySchema, V extends AnySchema>(k: K, v: V, o?: { readonly as?: 'entries' }): FlatMapSchema<K, V, 'entries'>;
    <K extends Exclude<PrimitiveKeySchema, StrSchema>, V extends AnySchema>(k: K, v: V, o: { readonly as: 'map' }): FlatMapSchema<K, V, 'map'>;
  },
  pagedMap, map: pagedMap,
  flatSet: ((k: any, o?: any) => mkAssoc(3, k, null, o)) as {
    <K extends AnyFixedKeySchema>(k: K, o?: { readonly as?: 'values' }): FlatSetSchema<K, 'values'>;
    <K extends Exclude<PrimitiveKeySchema, StrSchema>>(k: K, o: { readonly as: 'set' }): FlatSetSchema<K, 'set'>;
  },
  pagedSet, set: pagedSet, struct,
  fixedStruct: <F extends FixedFieldMap>(fields: F, opts?: StructOptions<F>): StructSchema<F, true> => { const s = struct(fields, opts); return req(s.fixedWidth !== null), s as StructSchema<F, true>; },
  enum: <const V extends readonly AnyVariant[]>(vs: V, opts?: { readonly wireNames?: Readonly<Record<string, string>> }): EnumSchema<V, false> => buildEnum(vs, false, opts),
  fixedEnum: <const V extends readonly AnyVariant[]>(vs: V, opts?: EnumOptions): EnumSchema<V, true> => buildEnum(vs, true, opts),
  unit: <N extends string>(name: N, tag?: number, wireName?: string): UnitVariant<N> => ({ name, ...(tag !== undefined ? { tag } : {}), ...(wireName !== undefined ? { wireName } : {}) }) as UnitVariant<N>,
  tuple: ((name: string, a: number | AnySchema, ...rest: AnySchema[]) => mkVar(name, a, rest, false)) as {
    <N extends string, P extends AnySchema>(name: N, payload: P): TupleVariant<N, P>;
    <N extends string, P extends AnySchema>(name: N, tag: number, payload: P): TupleVariant<N, P>;
    <N extends string, const P extends readonly [AnySchema, AnySchema, ...AnySchema[]]>(name: N, ...payloads: P): MultiTupleVariant<N, P>;
    <N extends string, const P extends readonly [AnySchema, AnySchema, ...AnySchema[]]>(name: N, tag: number, ...payloads: P): MultiTupleVariant<N, P>;
  },
  variant: ((name: string, a: number | FieldMap, ...rest: (FieldMap | StructOptions)[]) => mkVar(name, a, rest, true)) as {
    <N extends string, F extends FieldMap>(name: N, fields: F, opts?: StructOptions<F>): NamedVariant<N, F>;
    <N extends string, F extends FieldMap>(name: N, tag: number, fields: F, opts?: StructOptions<F>): NamedVariant<N, F>;
  },
  account, registry,
} as const;
