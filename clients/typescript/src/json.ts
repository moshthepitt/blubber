import {
  _j,
  type Address, type AnyAccountSchema, type AnySchema, type EnumMeta, type FieldMap,
  type Infer, type InferInput, type Simplify, type StructSchema, type TaggedOption,
} from './index.js';
import type { SignedSchema, TYPE_BRAND, UnsignedSchema } from './schema.js';

/** Special string encodings emitted for non-finite floats and `-0` in lossless JSON. */
export type NonFiniteFloatJson = 'NaN' | 'Infinity' | '-Infinity' | '-0';

type VariantJson<V> = V extends { readonly name: infer N extends string; readonly [TYPE_BRAND]?: { readonly variant: infer VS } }
  ? VS extends null ? { readonly __kind: N }
    : VS extends readonly [infer K extends string, infer P] ? Simplify<{ readonly __kind: N } & { readonly [PK in K]: InferJson<P> }>
    : VS extends FieldMap ? Simplify<{ readonly __kind: N } & { readonly [K in keyof VS]: InferJson<VS[K]> }> : never
  : never;

/** Infer the lossless JSON-serializable representation for any Blubber schema or account schema. */
export type InferJson<S> =
  S extends { readonly schema: StructSchema<infer F>; readonly discriminatorHex: string } ? Simplify<{ readonly [K in keyof F]: InferJson<F[K]> }> :
  S extends { readonly kind: 'newtype'; readonly repr: infer R } ? InferJson<R> :
  S extends UnsignedSchema<bigint> | SignedSchema<bigint> ? string :
  S extends UnsignedSchema<number> | SignedSchema<number> ? number :
  S extends { readonly kind: 'bool' } ? boolean :
  S extends { readonly kind: 'f32' | 'f64' } ? number | NonFiniteFloatJson :
  S extends { readonly kind: 'address' | 'str' } ? string :
  S extends { readonly kind: 'array' | 'list'; readonly elem: infer T } ? readonly InferJson<T>[] :
  S extends { readonly kind: 'set'; readonly key: infer K } ? readonly InferJson<K>[] :
  S extends { readonly kind: 'map'; readonly key: infer K; readonly value: infer V } ? readonly (readonly [InferJson<K>, InferJson<V>])[] :
  S extends { readonly kind: 'option' | 'fixedOption'; readonly child: infer T; readonly tagged: true } ? TaggedOption<InferJson<T>> :
  S extends { readonly kind: 'option' | 'fixedOption'; readonly child: infer T; readonly tagged: false } ? InferJson<T> | null :
  S extends { readonly kind: 'struct'; readonly fields: infer F extends FieldMap } ? Simplify<{ readonly [K in keyof F]: InferJson<F[K]> }> :
  S extends { readonly kind: 'enum'; readonly [TYPE_BRAND]?: { readonly variants: readonly (infer V)[] } } ? VariantJson<V> : never;

type JsonTarget = AnySchema | AnyAccountSchema;
const { d: checkDepth, i: checkIntRange, a: encodeAddress, b: encodeBase58, c: cmpU8, e: encKey, m: getMeta, p: prependErrorPath } = _j;
function fail(k: Parameters<typeof _j.f>[0], d?: string): never { return _j.f(k, null, d); }
function req(c: unknown, k: Parameters<typeof _j.f>[0] = 'InvalidSchema', d?: string): asserts c { if (!c) fail(k, d); }
const isObj = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object';
const unwrap = (t: JsonTarget): AnySchema => ('schema' in t && 'discriminatorHex' in t ? t.schema : t);
const dedupId = (v: unknown): string => JSON.stringify(v, (_, x) => (typeof x === 'bigint' ? `${x}n` : x));

function walk(schema: AnySchema, val: unknown, depth: number, toJson: boolean): unknown {
  req(depth > 0, 'DepthExceeded');
  const k = schema.kind, sub = depth - 1;
  if (k === 'newtype') return walk(schema.repr, val, sub, toJson);
  if (k === 'unsigned' || k === 'signed') {
    const signed = k === 'signed';
    if (!toJson && schema.width >= 8) {
      if (typeof val !== 'string' || !(signed ? /^-?\d+$/ : /^\d+$/).test(val)) fail('InvalidSchema');
      const big = BigInt(val);
      return checkIntRange(schema.width, signed, big), big;
    }
    checkIntRange(schema.width, signed, val);
    return toJson && schema.width >= 8 ? (val as bigint).toString() : val;
  }
  if (k === 'bool') return req(typeof val === 'boolean', 'InvalidBool'), val;
  if (k === 'f32' || k === 'f64') {
    if (!toJson) {
      if (val === 'NaN') return Number.NaN;
      if (val === 'Infinity') return Infinity;
      if (val === '-Infinity') return -Infinity;
      if (val === '-0') return -0;
    }
    req(typeof val === 'number', 'InvalidFloat');
    return !toJson ? val : val !== val ? 'NaN' : val === Infinity ? 'Infinity' : val === -Infinity ? '-Infinity' : Object.is(val, -0) ? '-0' : val;
  }
  if (k === 'address') {
    if (!toJson) return req(typeof val === 'string'), encodeAddress(val), val as Address;
    return typeof val === 'string' ? (encodeAddress(val), val as Address) : (encodeBase58(encodeAddress(val)) as unknown as Address);
  }
  if (k === 'str') return req(typeof val === 'string' && val.isWellFormed(), 'InvalidUtf8'), val;
  if (k === 'array' || k === 'list') {
    const ok = Array.isArray(val) || (toJson && schema.elem.kind === 'unsigned' && schema.elem.width === 1 && val instanceof Uint8Array);
    req(ok);
    const arr = val as ArrayLike<unknown>;
    if (k === 'array') req(arr.length === schema.len, 'InvalidBoundary');
    const out = new Array<unknown>(arr.length);
    for (let i = 0; i < arr.length; i++) {
      try { out[i] = walk(schema.elem, arr[i], sub, toJson); } catch (e) { prependErrorPath(e, i); }
    }
    return out;
  }
  if (k === 'set' || k === 'map') {
    const isSet = k === 'set';
    req(toJson ? isObj(val) && Symbol.iterator in val : Array.isArray(val));
    const rows: [Uint8Array | null, unknown][] = [], seen = new Set<string>();
    let i = 0, col: number | undefined;
    try {
      for (const item of val as Iterable<unknown>) {
        col = undefined;
        if (!isSet) req(Array.isArray(item) && item.length === 2);
        col = isSet ? undefined : 0;
        const rawK = isSet ? item : (item as unknown[])[0];
        const kv = walk(schema.key, rawK, sub, toJson);
        const kb = toJson ? encKey(schema.key, rawK, sub, false, true) : null;
        const id = dedupId(kv); req(!seen.has(id), 'DuplicateKey'); seen.add(id);
        if (isSet) rows.push([kb, kv]);
        else { col = 1; rows.push([kb, [kv, walk((schema as any).value, (item as unknown[])[1], sub, toJson)]]); }
        i++;
      }
    } catch (e) { prependErrorPath(e, i, col); }
    if (toJson) rows.sort((a, b) => cmpU8(a[0]!, b[0]!));
    const out = rows.map((r) => r[1]);
    if (!toJson) return isSet ? (schema.as === 'set' ? new Set(out) : out) : schema.as === 'map' ? new Map(out as [unknown, unknown][]) : out;
    return out;
  }
  if (k === 'option' || k === 'fixedOption') {
    if (schema.tagged) {
      const t = val as TaggedOption<unknown>;
      req(isObj(t) && Object.hasOwn(t, '__option') && (t.__option === 'None' || t.__option === 'Some'), 'InvalidTag');
      if (t.__option === 'None') return { __option: 'None' };
      try { req(Object.hasOwn(t, 'value')); return { __option: 'Some', value: walk(schema.child, t.value, sub, toJson) }; }
      catch (e) { prependErrorPath(e, 'value'); }
    }
    req(val !== undefined);
    return val === null ? null : walk(schema.child, val, sub, toJson);
  }
  if (k === 'struct') {
    req(isObj(val) && !Array.isArray(val));
    const out: Record<string, unknown> = {};
    let cur = '';
    try {
      for (const [name, fs] of Object.entries(schema.fields)) { cur = name; req(Object.hasOwn(val, name)); out[name] = walk(fs, val[name], sub, toJson); }
    } catch (e) { prependErrorPath(e, cur); }
    return out;
  }
  const kn = isObj(val) && Object.hasOwn(val, '__kind') ? val.__kind : undefined;
  const v = typeof kn === 'string' ? getMeta<EnumMeta>(schema)[1].get(kn) : undefined;
  if (!v) fail('InvalidTag', `unknown variant ${JSON.stringify(kn)}`);
  if (!v.payload) return { __kind: v.name };
  try {
    if (v.key !== undefined) { req(Object.hasOwn(val as Record<string, unknown>, v.key)); return { __kind: v.name, [v.key]: walk(v.payload, (val as Record<string, unknown>)[v.key], sub, toJson) }; }
    return { __kind: v.name, ...(walk(v.payload, val, sub, toJson) as Record<string, unknown>) };
  } catch (e) { if (v.key !== undefined) prependErrorPath(e, v.key); throw e; }
}

/** Convert a Blubber value or decoded account payload into a lossless JSON-safe object. */
export function toJsonValue<S extends JsonTarget>(schema: S, value: InferInput<S> | Infer<S>, opts?: { readonly maxDepth?: number }): InferJson<S> {
  return walk(unwrap(schema), value, checkDepth(opts?.maxDepth ?? ('maxDepth' in schema ? schema.maxDepth : 16)), true) as InferJson<S>;
}

/** Reconstruct a typed Blubber value from a JSON object produced by `toJsonValue` (or `JSON.parse`). */
export function fromJsonValue<S extends JsonTarget>(schema: S, json: unknown, opts?: { readonly maxDepth?: number }): Infer<S> {
  return walk(unwrap(schema), json, checkDepth(opts?.maxDepth ?? ('maxDepth' in schema ? schema.maxDepth : 16)), false) as Infer<S>;
}
