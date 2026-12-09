import { add, inR, req, u32, type Address, type ReadonlyUint8Array } from './codec-primitives.js';
import type { CodecIdentity, KeyDomainName } from './descriptor.js';

export const DEFAULT_MAX_DEPTH = 8;
export const MAX_DEPTH = 16;

export type Simplify<T> = { [K in keyof T]: T[K] } & {};
export type TaggedOption<T> = { readonly __option: 'None' } | { readonly __option: 'Some'; readonly value: T };

export interface SchemaBase<TOut, TIn = TOut> { readonly _out?: TOut; readonly _in?: TIn; readonly fixedWidth: number | null; readonly minSize: number; readonly depth: number; }
export interface KeySchemaBase<TOut, TIn = TOut> extends SchemaBase<TOut, TIn> { readonly fixedWidth: number; readonly domain: KeyDomainName; readonly width: number; }
export interface UnsignedSchema<T extends number | bigint> extends KeySchemaBase<T, T> { readonly kind: 'unsigned'; readonly width: 1 | 2 | 4 | 8 | 16; }
export interface SignedSchema<T extends number | bigint> extends KeySchemaBase<T, T> { readonly kind: 'signed'; readonly width: 1 | 2 | 4 | 8 | 16; }
export interface BoolSchema extends KeySchemaBase<boolean> { readonly kind: 'bool'; readonly width: 1; }
export interface F32Schema extends SchemaBase<number> { readonly kind: 'f32'; readonly fixedWidth: 4; }
export interface F64Schema extends SchemaBase<number> { readonly kind: 'f64'; readonly fixedWidth: 8; }
export interface AddressSchema extends KeySchemaBase<Address, string> { readonly kind: 'raw'; readonly fixedWidth: 32; readonly width: 32; readonly ad: true; }
export interface BytesSchema extends KeySchemaBase<Uint8Array, ReadonlyUint8Array | Uint8Array> { readonly kind: 'raw'; readonly width: number; readonly ad?: false; }
export interface StrSchema extends SchemaBase<string> { readonly kind: 'str'; readonly fixedWidth: null; }
export interface ByteListSchema extends SchemaBase<Uint8Array, ReadonlyUint8Array | Uint8Array> { readonly kind: 'list'; readonly fixedWidth: null; readonly child: UnsignedSchema<number>; readonly rb: true; }
export interface ListSchema<T extends AnySchema> extends SchemaBase<readonly Infer<T>[], readonly InferInput<T>[]> { readonly kind: 'list'; readonly fixedWidth: null; readonly child: T; readonly rb?: false; }
export interface MapSchema<K extends AnyKeySchema, V extends AnySchema> extends SchemaBase<readonly (readonly [Infer<K>, Infer<V>])[], Iterable<readonly [InferInput<K>, InferInput<V>]>> { readonly kind: 'map'; readonly fixedWidth: null; readonly key: K; readonly value: V; readonly keyCodec?: CodecIdentity; }
export interface OptionSchema<T extends AnySchema, Tagged extends boolean = false> extends SchemaBase<Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null, Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null> { readonly kind: 'option'; readonly fixedWidth: null; readonly child: T; readonly tagged: Tagged; }
export interface FixedOptionSchema<T extends AnySchema, Tagged extends boolean = false> extends SchemaBase<Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null, Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null> { readonly kind: 'fixedOption'; readonly fixedWidth: number; readonly child: T; readonly tagged: Tagged; }
export type FieldMap = Readonly<Record<string, AnySchema>>;
export type StructOut<F extends FieldMap> = { readonly [K in keyof F]: Infer<F[K]> };
export type StructIn<F extends FieldMap> = { readonly [K in keyof F]: InferInput<F[K]> };
export type AllFixed<F extends FieldMap> = { [K in keyof F]: F[K]['fixedWidth'] extends number ? true : false }[keyof F] extends true ? true : false;
export interface StructSchema<F extends FieldMap = FieldMap, Fixed extends boolean = boolean> extends SchemaBase<StructOut<F>, StructIn<F>> { readonly kind: 'struct'; readonly fixedWidth: Fixed extends true ? number : number | null; readonly fields: F; readonly ff: readonly (readonly [string, AnySchema, number])[]; readonly vf: readonly (readonly [string, AnySchema])[]; readonly fb: number; }
export interface VariantDef<N extends string, TOut, TIn> { readonly name: N; readonly tag: number; readonly payload?: AnySchema; readonly key?: string; readonly _out?: TOut; readonly _in?: TIn; }
export type UnitVariant<N extends string> = VariantDef<N, { readonly __kind: N }, { readonly __kind: N }>;
export type TupleVariant<N extends string, P extends AnySchema> = VariantDef<N, { readonly __kind: N; readonly value: Infer<P> }, { readonly __kind: N; readonly value: InferInput<P> }>;
export type NamedVariant<N extends string, F extends FieldMap> = VariantDef<N, Simplify<{ readonly __kind: N } & StructOut<F>>, Simplify<{ readonly __kind: N } & StructIn<F>>>;
export type AnyVariant = VariantDef<string, unknown, unknown>;
export type VariantOut<V> = V extends { readonly _out?: infer O } ? O : never;
export type VariantIn<V> = V extends { readonly _in?: infer I } ? I : never;
export interface EnumSchema<V extends readonly AnyVariant[] = readonly AnyVariant[], Fixed extends boolean = boolean> extends SchemaBase<VariantOut<V[number]>, VariantIn<V[number]>> { readonly kind: 'enum'; readonly fixedWidth: Fixed extends true ? number : null; readonly rule: 1 | 2 | 3; readonly variants: readonly AnyVariant[]; }
export type AnyKeySchema = UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> | BoolSchema | AddressSchema | BytesSchema;
export type AnySchema = AnyKeySchema | F32Schema | F64Schema | StrSchema | ByteListSchema | ListSchema<AnySchema> | MapSchema<AnyKeySchema, AnySchema> | OptionSchema<AnySchema, boolean> | FixedOptionSchema<AnySchema, boolean> | StructSchema<FieldMap> | EnumSchema<readonly AnyVariant[]>;
export type Schema<TOut = unknown, TIn = TOut> = SchemaBase<TOut, TIn>;
export type Infer<S> = S extends { readonly _out?: infer O } ? O : never;
export type InferInput<S> = S extends { readonly _in?: infer I } ? I : never;
export interface FixedOptionFn {
  <T extends AnySchema>(child: T, opts?: { readonly tagged?: false }): FixedOptionSchema<T, false>;
  <T extends AnySchema>(child: T, opts: { readonly tagged: true }): FixedOptionSchema<T, true>;
}

const chkT = (t: number) => req(inR(t, 0, 255));
const mk = <S>(kind: string, fixedWidth: number | null, minSize: number, depth: number, extra?: object): S =>
  (req(depth <= MAX_DEPTH), { kind, fixedWidth, minSize, depth, ...extra } as S);
const lf = <S>(k: string, w: number | null, x?: object): (() => S) => { const s = mk<S>(k, w, w ?? 0, 1, x); return () => s; };
const num = <K extends 'unsigned' | 'signed', T extends number | bigint>(k: K, w: 1 | 2 | 4 | 8 | 16) =>
  lf<K extends 'unsigned' ? UnsignedSchema<T> : SignedSchema<T>>(k, w, { width: w, domain: k });
const u = <T extends number | bigint>(w: 1 | 2 | 4 | 8 | 16) => num<'unsigned', T>('unsigned', w);
const i = <T extends number | bigint>(w: 1 | 2 | 4 | 8 | 16) => num<'signed', T>('signed', w);
const mkOpt = <S>(fx: boolean, c: AnySchema, tagged: boolean): S => {
  req((!fx || c.fixedWidth) && (tagged || !((c.kind === 'option' || c.kind === 'fixedOption') && !c.tagged)));
  const w = fx ? add(1, c.fixedWidth!) : null;
  return mk(fx ? 'fixedOption' : 'option', w, w ?? 1, c.depth + 1, { child: c, tagged });
};

export function struct<F extends FieldMap>(fields: F): StructSchema<F, AllFixed<F>> {
  const es = Object.entries(fields);
  req(es.length && es.length <= 0xffff);
  const ff: [string, AnySchema, number][] = [], vf: [string, AnySchema][] = [];
  let fb = 0, vm = 0, md = 0;
  for (const [n, s] of es) {
    md = Math.max(md, s.depth);
    s.fixedWidth !== null ? (ff.push([n, s, fb]), fb = add(fb, s.fixedWidth)) : (vf.push([n, s]), vm = add(vm, s.minSize));
  }
  const m = vf.length;
  return mk('struct', m ? null : fb, add(add(fb, m > 1 ? (m - 1) * 4 : 0), vm), md + 1, { fields, ff, vf, fb });
}

function buildEnum<const V extends readonly AnyVariant[], Fixed extends boolean>(vs: V, fx: Fixed, pad: boolean): EnumSchema<V, Fixed> {
  req(vs.length && vs.length <= 256);
  const sorted = [...vs].sort((a, b) => a.tag - b.tag), seen = new Set<string>();
  let md = 0, ms = Infinity, lo = Infinity, hi = -1;
  sorted.forEach((v, j) => {
    req(!(j && sorted[j - 1]!.tag === v.tag) && !seen.has(v.name));
    seen.add(v.name);
    const p = v.payload, pw = p ? p.fixedWidth : 0;
    if (p) md = Math.max(md, p.depth);
    ms = Math.min(ms, p ? add(1, p.minSize) : 1);
    if (fx) { req(pw !== null && (!p || pw > 0)); lo = Math.min(lo, pw!); hi = Math.max(hi, pw!); }
  });
  let rule: 1 | 2 | 3 = 1, fw: number | null = null;
  if (fx) { const t = add(1, hi); req(t <= 128 && (pad ? lo < hi : lo === hi)); rule = pad ? 3 : 2; fw = ms = t; }
  return mk('enum', fw, ms, md + 1, { rule, variants: sorted });
}

const u8Leaf = u<number>(1), blObj = mk<ByteListSchema>('list', null, 4, 2, { child: u8Leaf(), rb: true });

export const schemaBuilders = {
  u8: u8Leaf, u16: u<number>(2), u32: u<number>(4), u64: u<bigint>(8), u128: u<bigint>(16),
  i8: i<number>(1), i16: i<number>(2), i32: i<number>(4), i64: i<bigint>(8), i128: i<bigint>(16),
  bool: lf<BoolSchema>('bool', 1, { width: 1, domain: 'bool' }),
  f32: lf<F32Schema>('f32', 4), f64: lf<F64Schema>('f64', 8),
  address: lf<AddressSchema>('raw', 32, { width: 32, domain: 'raw', ad: true }),
  str: lf<StrSchema>('str', null), byteList: (): ByteListSchema => blObj,
  bytes: (w: number): BytesSchema => (req(w > 0 && u32(w)), mk('raw', w, w, 1, { width: w, domain: 'raw' })),
  list: <T extends AnySchema>(child: T): ListSchema<T> => mk('list', null, 4, child.depth + 1, { child }),
  map: <K extends AnyKeySchema, V extends AnySchema>(key: K, value: V, opts?: { readonly keyCodec?: CodecIdentity }): MapSchema<K, V> =>
    (req(key.domain && key.fixedWidth > 0), mk('map', null, 4, value.depth + 1, { key, value, ...(opts?.keyCodec ? { keyCodec: opts.keyCodec } : {}) })),
  option: <T extends AnySchema>(c: T): OptionSchema<T, false> => mkOpt(false, c, false),
  taggedOption: <T extends AnySchema>(c: T): OptionSchema<T, true> => mkOpt(false, c, true),
  fixedOption: ((c: AnySchema, o?: { readonly tagged?: boolean }) => mkOpt(true, c, o?.tagged === true)) as FixedOptionFn,
  struct,
  fixedStruct: <F extends FieldMap>(f: F): StructSchema<F, true> => { const s = struct(f); req(s.fixedWidth !== null); return s as StructSchema<F, true>; },
  enum: <const V extends readonly AnyVariant[]>(vs: V): EnumSchema<V, false> => buildEnum(vs, false, false),
  fixedEnum: <const V extends readonly AnyVariant[]>(vs: V, opts?: { readonly padded?: boolean }): EnumSchema<V, true> => buildEnum(vs, true, opts?.padded === true),
  unit: <N extends string>(name: N, tag: number): UnitVariant<N> => (chkT(tag), { name, tag }),
  tuple: <N extends string, P extends AnySchema>(name: N, tag: number, payload: P): TupleVariant<N, P> => (chkT(tag), { name, tag, payload, key: 'value' }),
  variant: <N extends string, F extends FieldMap>(name: N, tag: number, f: F): NamedVariant<N, F> => {
    chkT(tag);
    const es = Object.entries(f);
    req(es.length && !es.some(([k]) => k === '__kind'));
    return es.length === 1 ? { name, tag, payload: es[0]![1], key: es[0]![0] } : { name, tag, payload: struct(f) };
  },
} as const;
