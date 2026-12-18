import { base58 } from '@scure/base';
import {
  BlubberError,
  formatPath,
  type Address,
  type AnyAccountSchema,
  type AnySchema,
  type BlubberErrorKind,
  type FieldMap,
  type Infer,
  type InferInput,
  type MapMode,
  type PathSegment,
  type Simplify,
  type StructSchema,
  type TaggedOption,
} from './index.js';
import type { EnumSchema, ResolvedVariantDef, SignedSchema, TYPE_BRAND, UnsignedSchema } from './schema.js';

/** Special string encodings emitted for non-finite floats and `-0` in lossless JSON. */
export type NonFiniteFloatJson = 'NaN' | 'Infinity' | '-Infinity' | '-0';

type VariantJson<V> = V extends {
  readonly name: infer N extends string;
  readonly [TYPE_BRAND]?: { readonly variant: infer VS };
}
  ? VS extends null
    ? { readonly __kind: N }
    : VS extends readonly [infer K extends string, infer P]
      ? Simplify<{ readonly __kind: N } & { readonly [PK in K]: InferJson<P> }>
      : VS extends FieldMap
        ? Simplify<{ readonly __kind: N } & { readonly [K in keyof VS]: InferJson<VS[K]> }>
        : never
  : never;

/** Infer the lossless JSON-serializable representation for any Blubber value or account schema. */
export type InferJson<S> = S extends { readonly schema: StructSchema<infer F>; readonly discriminatorHex: string }
  ? Simplify<{ readonly [K in keyof F]: InferJson<F[K]> }>
  : S extends { readonly kind: 'custom'; readonly wire: infer W }
    ? InferJson<W>
    : S extends UnsignedSchema<bigint> | SignedSchema<bigint>
      ? string
      : S extends UnsignedSchema<number> | SignedSchema<number>
        ? number
        : S extends { readonly kind: 'bool' }
          ? boolean
          : S extends { readonly kind: 'f32' | 'f64' }
            ? number | NonFiniteFloatJson
            : S extends { readonly kind: 'address' | 'raw' | 'byteList' | 'str' }
              ? string
              : S extends { readonly kind: 'list'; readonly child: infer T }
                ? readonly InferJson<T>[]
                : S extends { readonly kind: 'map'; readonly key: infer K; readonly value: infer V; readonly as: MapMode }
                  ? readonly (readonly [InferJson<K>, InferJson<V>])[]
                  : S extends { readonly kind: 'option' | 'fixedOption'; readonly child: infer T; readonly tagged: true }
                    ? TaggedOption<InferJson<T>>
                    : S extends { readonly kind: 'option' | 'fixedOption'; readonly child: infer T; readonly tagged: false }
                      ? InferJson<T> | null
                      : S extends { readonly kind: 'struct'; readonly fields: infer F extends FieldMap }
                        ? Simplify<{ readonly [K in keyof F]: InferJson<F[K]> }>
                        : S extends {
                              readonly kind: 'enum';
                              readonly [TYPE_BRAND]?: { readonly variants: readonly (infer V)[] };
                            }
                          ? VariantJson<V>
                          : never;

type JsonTarget = AnySchema | AnyAccountSchema;

const SIGN_BIT_64 = 1n << 63n;
const U64_LIM = 1n << 64n;
const HEX_LUT = /* @__PURE__ */ Array.from({ length: 256 }, (_, i) => (256 | i).toString(16).slice(1));
const STRUCT_FIELDS = new WeakMap<StructSchema, readonly (readonly [string, AnySchema])[]>();
const ENUM_VARIANTS = new WeakMap<EnumSchema, ReadonlyMap<string, ResolvedVariantDef>>();

const getFields = (s: StructSchema): readonly (readonly [string, AnySchema])[] => {
  let e = STRUCT_FIELDS.get(s);
  if (!e) STRUCT_FIELDS.set(s, (e = Object.entries(s.fields)));
  return e;
};

const getVariants = (s: EnumSchema): ReadonlyMap<string, ResolvedVariantDef> => {
  let m = ENUM_VARIANTS.get(s);
  if (!m) {
    m = new Map(s.variants.map((v) => [v.name, v]));
    ENUM_VARIANTS.set(s, m);
  }
  return m;
};

function fail(kind: BlubberErrorKind, detail?: string): never {
  throw new BlubberError(kind, null, detail);
}

function req(cond: unknown, kind: BlubberErrorKind = 'InvalidSchema', detail?: string): asserts cond {
  if (!cond) fail(kind, detail);
}

function prependPath(error: unknown, ...segments: (PathSegment | undefined)[]): never {
  if (error instanceof BlubberError) {
    const path = error.path as PathSegment[];
    let added = false;
    for (let i = segments.length; i--; ) {
      if (segments[i] !== undefined) {
        path.unshift(segments[i]!);
        added = true;
      }
    }
    if (added) {
      error.message = `${error.kind} (0x${error.code.toString(16).toUpperCase()}) at ${formatPath(path)}${error.detail ? `: ${error.detail}` : ''}`;
    }
  }
  throw error;
}

const isObj = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object';

const unwrapSchema = (schemaOrAccount: JsonTarget): AnySchema =>
  'schema' in schemaOrAccount && 'discriminatorHex' in schemaOrAccount ? schemaOrAccount.schema : schemaOrAccount;

const asBytes = (value: unknown): Uint8Array => {
  req(ArrayBuffer.isView(value) && value instanceof Uint8Array, 'InvalidSchema', 'expected Uint8Array');
  return value.constructor === Uint8Array ? value : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
};

const toHex = (bytes: Uint8Array): string => {
  let out = '';
  for (let i = 0; i < bytes.length; i++) out += HEX_LUT[bytes[i]!]!;
  return out;
};

function hexNibble(code: number): number {
  if (code >= 48 && code <= 57) return code - 48;
  const lc = code | 32;
  if (lc >= 97 && lc <= 102) return lc - 87;
  return -1;
}

function fromHex(hex: unknown): Uint8Array {
  if (typeof hex !== 'string' || (hex.length & 1) !== 0) fail('InvalidSchema', 'expected even-length hex string');
  const len = hex.length >>> 1;
  const out = new Uint8Array(len);
  for (let i = 0; i < len; i++) {
    const hi = hexNibble(hex.charCodeAt(i * 2));
    const lo = hexNibble(hex.charCodeAt(i * 2 + 1));
    if ((hi | lo) < 0) fail('InvalidSchema', 'expected even-length hex string');
    out[i] = (hi << 4) | lo;
  }
  return out;
}

function checkAddress(value: unknown): Address {
  if (typeof value === 'string') {
    try {
      if (base58.decode(value).length === 32) return value as Address;
    } catch {}
  }
  return fail('InvalidSchema', 'expected 32-byte base58 address');
}

function checkIntRange(width: 1 | 2 | 4 | 8 | 16, signed: boolean, value: unknown): void {
  const bits = width * 8;
  const shift = bits - (signed ? 1 : 0);
  const small = width <= 4;
  if (!(small ? typeof value === 'number' && Number.isSafeInteger(value) : typeof value === 'bigint')) {
    fail('InvalidSchema', `expected ${signed ? 'i' : 'u'}${bits}${small ? '' : ' bigint'}`);
  }
  const lim = small ? 2 ** shift : width === 8 ? (signed ? SIGN_BIT_64 : U64_LIM) : 1n << BigInt(shift);
  if ((value as number) < (signed ? -(lim as number) : 0) || (value as number) >= (lim as number)) {
    fail('ArithmeticOverflow', `${value} out of ${signed ? 'i' : 'u'}${bits}`);
  }
}

const checkDepth = (d: number): number => (req(Number.isSafeInteger(d) && d >= 1 && d <= 16), d);

function toJsonNode(schema: AnySchema, value: unknown, depth: number): unknown {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return toJsonNode(schema.wire, value, depth);
  const sub = depth - 1;
  if (kind === 'unsigned' || kind === 'signed') {
    checkIntRange(schema.width, kind === 'signed', value);
    return schema.width >= 8 ? (value as bigint).toString() : value;
  }
  if (kind === 'bool') return req(typeof value === 'boolean', 'InvalidBool'), value;
  if (kind === 'f32' || kind === 'f64') {
    req(typeof value === 'number', 'InvalidFloat');
    return value !== value
      ? 'NaN'
      : value === Infinity
        ? 'Infinity'
        : value === -Infinity
          ? '-Infinity'
          : Object.is(value, -0)
            ? '-0'
            : value;
  }
  if (kind === 'address') return checkAddress(value);
  if (kind === 'raw') {
    const raw = asBytes(value);
    req(raw.length === schema.width, 'InvalidBoundary');
    return toHex(raw);
  }
  if (kind === 'byteList') {
    const raw = asBytes(value);
    req(!raw.length || sub > 0, 'DepthExceeded');
    return toHex(raw);
  }
  if (kind === 'str') return req(typeof value === 'string' && value.isWellFormed(), 'InvalidUtf8'), value;
  if (kind === 'list') {
    req(Array.isArray(value));
    const out = new Array<unknown>(value.length);
    let i = 0;
    try {
      for (; i < value.length; i++) out[i] = toJsonNode(schema.child, value[i], sub);
    } catch (e) {
      prependPath(e, i);
    }
    return out;
  }
  if (kind === 'map') {
    req(isObj(value) && Symbol.iterator in value);
    const out: [unknown, unknown][] = [];
    let i = 0;
    let col: number | undefined;
    try {
      for (const pair of value as Iterable<readonly [unknown, unknown]>) {
        col = undefined;
        req(Array.isArray(pair) && pair.length >= 2);
        col = 0;
        const k = toJsonNode(schema.key, pair[0], 1);
        col = 1;
        const v = toJsonNode(schema.value, pair[1], sub);
        out.push([k, v]);
        i++;
      }
    } catch (e) {
      prependPath(e, i, col);
    }
    return out;
  }
  if (kind === 'option' || kind === 'fixedOption') {
    if (schema.tagged) {
      const tagged = value as TaggedOption<unknown>;
      req(
        isObj(tagged) && Object.hasOwn(tagged, '__option') && (tagged.__option === 'None' || tagged.__option === 'Some'),
        'InvalidTag',
      );
      if (tagged.__option === 'None') return { __option: 'None' };
      try {
        req(Object.hasOwn(tagged, 'value'));
        return { __option: 'Some', value: toJsonNode(schema.child, tagged.value, sub) };
      } catch (e) {
        prependPath(e, 'value');
      }
    }
    req(value !== undefined, 'InvalidSchema', 'got undefined for nullable option, use null');
    return value === null ? null : toJsonNode(schema.child, value, sub);
  }
  if (kind === 'struct') {
    req(isObj(value) && !Array.isArray(value));
    const out: Record<string, unknown> = {};
    let cur = '';
    try {
      for (const [name, fieldSchema] of getFields(schema)) {
        cur = name;
        req(Object.hasOwn(value, name));
        out[name] = toJsonNode(fieldSchema, value[name], sub);
      }
    } catch (e) {
      prependPath(e, cur);
    }
    return out;
  }
  const kindName = isObj(value) && Object.hasOwn(value, '__kind') ? value.__kind : undefined;
  const variant = typeof kindName === 'string' ? getVariants(schema).get(kindName) : undefined;
  if (!variant) fail('InvalidTag', `variant ${JSON.stringify(kindName)}; valid: ${schema.variants.map((e) => e.name).join(', ')}`);
  if (!variant.payload) return { __kind: variant.name };
  try {
    if (variant.key !== undefined) {
      req(Object.hasOwn(value as Record<string, unknown>, variant.key));
      return { __kind: variant.name, [variant.key]: toJsonNode(variant.payload, (value as Record<string, unknown>)[variant.key], sub) };
    }
    return { __kind: variant.name, ...(toJsonNode(variant.payload, value, sub) as Record<string, unknown>) };
  } catch (e) {
    if (variant.key !== undefined) prependPath(e, variant.key);
    throw e;
  }
}

function fromJsonNode(schema: AnySchema, json: unknown, depth: number): unknown {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return fromJsonNode(schema.wire, json, depth);
  const sub = depth - 1;
  if (kind === 'unsigned' || kind === 'signed') {
    const signed = kind === 'signed';
    if (schema.width >= 8) {
      if (typeof json !== 'string' || !(signed ? /^-?\d+$/ : /^\d+$/).test(json)) {
        fail('InvalidSchema', `expected ${signed ? 'i' : 'u'}${schema.width * 8} string`);
      }
      const parsed = BigInt(json);
      checkIntRange(schema.width, signed, parsed);
      return parsed;
    }
    checkIntRange(schema.width, signed, json);
    return json;
  }
  if (kind === 'bool') return req(typeof json === 'boolean', 'InvalidBool'), json;
  if (kind === 'f32' || kind === 'f64') {
    if (json === 'NaN') return Number.NaN;
    if (json === 'Infinity') return Number.POSITIVE_INFINITY;
    if (json === '-Infinity') return Number.NEGATIVE_INFINITY;
    if (json === '-0') return -0;
    return req(typeof json === 'number', 'InvalidFloat'), json;
  }
  if (kind === 'address') return checkAddress(json);
  if (kind === 'raw') {
    const bytes = fromHex(json);
    req(bytes.length === schema.width, 'InvalidBoundary');
    return bytes;
  }
  if (kind === 'byteList') {
    const bytes = fromHex(json);
    req(!bytes.length || sub > 0, 'DepthExceeded');
    return bytes;
  }
  if (kind === 'str') return req(typeof json === 'string' && json.isWellFormed(), 'InvalidUtf8'), json;
  if (kind === 'list') {
    req(Array.isArray(json));
    const out = new Array<unknown>(json.length);
    let i = 0;
    try {
      for (; i < json.length; i++) out[i] = fromJsonNode(schema.child, json[i], sub);
    } catch (e) {
      prependPath(e, i);
    }
    return out;
  }
  if (kind === 'map') {
    req(Array.isArray(json));
    const asMap = schema.as === 'map';
    const seen = new Set<unknown>();
    const mapOut = asMap ? new Map<unknown, unknown>() : null;
    const entries = asMap ? null : new Array<[unknown, unknown]>(json.length);
    let i = 0;
    let col: number | undefined;
    try {
      for (; i < json.length; i++) {
        const pair = json[i];
        col = undefined;
        req(Array.isArray(pair) && pair.length === 2);
        col = 0;
        const k = fromJsonNode(schema.key, pair[0], 1);
        const dedupKey = k instanceof Uint8Array ? toHex(k) : k;
        req(!seen.has(dedupKey), 'DuplicateKey');
        seen.add(dedupKey);
        col = 1;
        const v = fromJsonNode(schema.value, pair[1], sub);
        if (mapOut) mapOut.set(k, v);
        else entries![i] = [k, v];
      }
    } catch (e) {
      prependPath(e, i, col);
    }
    return mapOut ?? entries;
  }
  if (kind === 'option' || kind === 'fixedOption') {
    if (schema.tagged) {
      const tagged = json as TaggedOption<unknown>;
      req(
        isObj(tagged) && Object.hasOwn(tagged, '__option') && (tagged.__option === 'None' || tagged.__option === 'Some'),
        'InvalidTag',
      );
      if (tagged.__option === 'None') return { __option: 'None' };
      try {
        req(Object.hasOwn(tagged, 'value'));
        return { __option: 'Some', value: fromJsonNode(schema.child, tagged.value, sub) };
      } catch (e) {
        prependPath(e, 'value');
      }
    }
    req(json !== undefined, 'InvalidSchema', 'got undefined for nullable option, use null');
    return json === null ? null : fromJsonNode(schema.child, json, sub);
  }
  if (kind === 'struct') {
    req(isObj(json) && !Array.isArray(json));
    const out: Record<string, unknown> = {};
    let cur = '';
    try {
      for (const [name, fieldSchema] of getFields(schema)) {
        cur = name;
        req(Object.hasOwn(json, name));
        out[name] = fromJsonNode(fieldSchema, json[name], sub);
      }
    } catch (e) {
      prependPath(e, cur);
    }
    return out;
  }
  const kindName = isObj(json) && Object.hasOwn(json, '__kind') ? json.__kind : undefined;
  const variant = typeof kindName === 'string' ? getVariants(schema).get(kindName) : undefined;
  if (!variant) fail('InvalidTag', `variant ${JSON.stringify(kindName)}; valid: ${schema.variants.map((e) => e.name).join(', ')}`);
  if (!variant.payload) return { __kind: variant.name };
  try {
    if (variant.key !== undefined) {
      req(Object.hasOwn(json as Record<string, unknown>, variant.key));
      return { __kind: variant.name, [variant.key]: fromJsonNode(variant.payload, (json as Record<string, unknown>)[variant.key], sub) };
    }
    return { __kind: variant.name, ...(fromJsonNode(variant.payload, json, sub) as Record<string, unknown>) };
  } catch (e) {
    if (variant.key !== undefined) prependPath(e, variant.key);
    throw e;
  }
}

/**
 * Convert a Blubber value or decoded account payload into a lossless JSON-safe object
 * (`bigint` -> decimal string, `Uint8Array` -> lowercase hex, `Map` -> `[k, v][]`, non-finite floats and `-0` -> string).
 * String fields (`b.str()`) are preserved untouched.
 */
export function toJsonValue<S extends JsonTarget>(
  schema: S,
  value: InferInput<S> | Infer<S>,
  opts?: { readonly maxDepth?: number },
): InferJson<S> {
  const depth = opts?.maxDepth ?? ('maxDepth' in schema ? schema.maxDepth : 8);
  return toJsonNode(unwrapSchema(schema), value, checkDepth(depth)) as InferJson<S>;
}

/**
 * Reconstruct a typed Blubber value from a JSON object produced by `toJsonValue` (or `JSON.parse`),
 * validating every field according to `schema` without corrupting numeric or hex `b.str()` fields.
 */
export function fromJsonValue<S extends JsonTarget>(
  schema: S,
  json: unknown,
  opts?: { readonly maxDepth?: number },
): Infer<S> {
  const depth = opts?.maxDepth ?? ('maxDepth' in schema ? schema.maxDepth : 8);
  return fromJsonNode(unwrapSchema(schema), json, checkDepth(depth)) as Infer<S>;
}
