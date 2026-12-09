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
import type { SignedSchema, TYPE_BRAND, UnsignedSchema } from './schema.js';

/** Special string encodings emitted for non-finite IEEE-754 floats in lossless JSON. */
export type NonFiniteFloatJson = 'NaN' | 'Infinity' | '-Infinity';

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
    for (let i = segments.length - 1; i >= 0; i--) {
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

const toHex = (bytes: Uint8Array): string => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');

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
  const name = `${signed ? 'i' : 'u'}${bits}`;
  if (width <= 4) {
    req(typeof value === 'number' && Number.isSafeInteger(value), 'InvalidSchema', `expected ${name}`);
    const lim = 2 ** (bits - (signed ? 1 : 0));
    req(value >= (signed ? -lim : 0) && value < lim, 'ArithmeticOverflow', `${value} out of ${name}`);
  } else {
    req(typeof value === 'bigint', 'InvalidSchema', `expected ${name} bigint`);
    const lim = 1n << BigInt(bits - (signed ? 1 : 0));
    req(value >= (signed ? -lim : 0n) && value < lim, 'ArithmeticOverflow', `${value} out of ${name}`);
  }
}

function fromHex(hex: unknown): Uint8Array {
  req(typeof hex === 'string' && hex.length % 2 === 0 && /^[0-9a-fA-F]*$/.test(hex), 'InvalidSchema', 'expected even-length hex string');
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

function toJsonNode(schema: AnySchema, value: unknown): unknown {
  const kind = schema.kind;
  if (kind === 'custom') return toJsonNode(schema.wire, value);
  if (kind === 'unsigned' || kind === 'signed') {
    checkIntRange(schema.width, kind === 'signed', value);
    return schema.width >= 8 ? (value as bigint).toString() : value;
  }
  if (kind === 'bool') return req(typeof value === 'boolean', 'InvalidBool'), value;
  if (kind === 'f32' || kind === 'f64') {
    req(typeof value === 'number', 'InvalidFloat');
    return Number.isNaN(value) ? 'NaN' : value === Infinity ? 'Infinity' : value === -Infinity ? '-Infinity' : value;
  }
  if (kind === 'address') return checkAddress(value);
  if (kind === 'raw') {
    const raw = asBytes(value);
    req(raw.length === schema.width, 'InvalidBoundary');
    return toHex(raw);
  }
  if (kind === 'byteList') return toHex(asBytes(value));
  if (kind === 'str') return req(typeof value === 'string' && value.isWellFormed(), 'InvalidUtf8'), value;
  if (kind === 'list') {
    req(Array.isArray(value));
    return value.map((item, i) => {
      try {
        return toJsonNode(schema.child, item);
      } catch (e) {
        prependPath(e, i);
      }
    });
  }
  if (kind === 'map') {
    req(isObj(value) && Symbol.iterator in value);
    const out: [unknown, unknown][] = [];
    let i = 0;
    for (const pair of value as Iterable<readonly [unknown, unknown]>) {
      try {
        req(Array.isArray(pair) && pair.length >= 2);
      } catch (e) {
        prependPath(e, i);
      }
      let k: unknown;
      let v: unknown;
      try {
        k = toJsonNode(schema.key, pair[0]);
      } catch (e) {
        prependPath(e, i, 0);
      }
      try {
        v = toJsonNode(schema.value, pair[1]);
      } catch (e) {
        prependPath(e, i, 1);
      }
      out.push([k, v]);
      i++;
    }
    return out;
  }
  if (kind === 'option' || kind === 'fixedOption') {
    if (schema.tagged) {
      const tagged = value as TaggedOption<unknown>;
      req(isObj(tagged) && (tagged.__option === 'None' || tagged.__option === 'Some'), 'InvalidTag');
      if (tagged.__option === 'None') return { __option: 'None' };
      try {
        return { __option: 'Some', value: toJsonNode(schema.child, tagged.value) };
      } catch (e) {
        prependPath(e, 'value');
      }
    }
    req(value !== undefined, 'InvalidSchema', 'got undefined for nullable option, use null');
    return value === null ? null : toJsonNode(schema.child, value);
  }
  if (kind === 'struct') {
    req(isObj(value));
    const out: Record<string, unknown> = {};
    for (const [name, fieldSchema] of Object.entries(schema.fields)) {
      try {
        out[name] = toJsonNode(fieldSchema, value[name]);
      } catch (e) {
        prependPath(e, name);
      }
    }
    return out;
  }
  const kindName = isObj(value) ? value.__kind : undefined;
  const variant = typeof kindName === 'string' ? schema.variants.find((e) => e.name === kindName) : undefined;
  req(variant, 'InvalidTag', `variant ${JSON.stringify(kindName)}; valid: ${schema.variants.map((e) => e.name).join(', ')}`);
  if (!variant.payload) return { __kind: variant.name };
  try {
    if (variant.key !== undefined) {
      return { __kind: variant.name, [variant.key]: toJsonNode(variant.payload, (value as Record<string, unknown>)[variant.key]) };
    }
    return { __kind: variant.name, ...(toJsonNode(variant.payload, value) as Record<string, unknown>) };
  } catch (e) {
    if (variant.key !== undefined) prependPath(e, variant.key);
    throw e;
  }
}

function fromJsonNode(schema: AnySchema, json: unknown): unknown {
  const kind = schema.kind;
  if (kind === 'custom') return fromJsonNode(schema.wire, json);
  if (kind === 'unsigned' || kind === 'signed') {
    const signed = kind === 'signed';
    if (schema.width >= 8) {
      req(typeof json === 'string' && (signed ? /^-?\d+$/ : /^\d+$/).test(json), 'InvalidSchema', `expected ${signed ? 'i' : 'u'}${schema.width * 8} string`);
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
    return req(typeof json === 'number', 'InvalidFloat'), json;
  }
  if (kind === 'address') return checkAddress(json);
  if (kind === 'raw') {
    const bytes = fromHex(json);
    req(bytes.length === schema.width, 'InvalidBoundary');
    return bytes;
  }
  if (kind === 'byteList') return fromHex(json);
  if (kind === 'str') return req(typeof json === 'string' && json.isWellFormed(), 'InvalidUtf8'), json;
  if (kind === 'list') {
    req(Array.isArray(json));
    return json.map((item, i) => {
      try {
        return fromJsonNode(schema.child, item);
      } catch (e) {
        prependPath(e, i);
      }
    });
  }
  if (kind === 'map') {
    req(Array.isArray(json));
    const asMap = schema.as === 'map';
    const mapOut = asMap ? new Map<unknown, unknown>() : null;
    const entries = asMap ? null : new Array<[unknown, unknown]>(json.length);
    for (let i = 0; i < json.length; i++) {
      const pair = json[i];
      try {
        req(Array.isArray(pair) && pair.length === 2);
      } catch (e) {
        prependPath(e, i);
      }
      let k: unknown;
      let v: unknown;
      try {
        k = fromJsonNode(schema.key, pair[0]);
        if (mapOut) req(!mapOut.has(k), 'DuplicateKey');
      } catch (e) {
        prependPath(e, i, 0);
      }
      try {
        v = fromJsonNode(schema.value, pair[1]);
      } catch (e) {
        prependPath(e, i, 1);
      }
      if (mapOut) mapOut.set(k, v);
      else entries![i] = [k, v];
    }
    return mapOut ?? entries;
  }
  if (kind === 'option' || kind === 'fixedOption') {
    if (schema.tagged) {
      const tagged = json as TaggedOption<unknown>;
      req(isObj(tagged) && (tagged.__option === 'None' || tagged.__option === 'Some'), 'InvalidTag');
      if (tagged.__option === 'None') return { __option: 'None' };
      try {
        return { __option: 'Some', value: fromJsonNode(schema.child, tagged.value) };
      } catch (e) {
        prependPath(e, 'value');
      }
    }
    req(json !== undefined, 'InvalidSchema', 'got undefined for nullable option, use null');
    return json === null ? null : fromJsonNode(schema.child, json);
  }
  if (kind === 'struct') {
    req(isObj(json) && !Array.isArray(json));
    const out: Record<string, unknown> = {};
    for (const [name, fieldSchema] of Object.entries(schema.fields)) {
      try {
        out[name] = fromJsonNode(fieldSchema, json[name]);
      } catch (e) {
        prependPath(e, name);
      }
    }
    return out;
  }
  const kindName = isObj(json) ? json.__kind : undefined;
  const variant = typeof kindName === 'string' ? schema.variants.find((e) => e.name === kindName) : undefined;
  req(variant, 'InvalidTag', `variant ${JSON.stringify(kindName)}; valid: ${schema.variants.map((e) => e.name).join(', ')}`);
  if (!variant.payload) return { __kind: variant.name };
  try {
    if (variant.key !== undefined) {
      return { __kind: variant.name, [variant.key]: fromJsonNode(variant.payload, (json as Record<string, unknown>)[variant.key]) };
    }
    return { __kind: variant.name, ...(fromJsonNode(variant.payload, json) as Record<string, unknown>) };
  } catch (e) {
    if (variant.key !== undefined) prependPath(e, variant.key);
    throw e;
  }
}

/**
 * Convert a Blubber value or decoded account payload into a lossless JSON-safe object
 * (`bigint` -> decimal string, `Uint8Array` -> lowercase hex, `Map` -> `[k, v][]`, non-finite floats -> string).
 * String fields (`b.str()`) are preserved untouched.
 */
export function toJsonValue<S extends JsonTarget>(schema: S, value: InferInput<S> | Infer<S>): InferJson<S> {
  return toJsonNode(unwrapSchema(schema), value) as InferJson<S>;
}

/**
 * Reconstruct a typed Blubber value from a JSON object produced by `toJsonValue` (or `JSON.parse`),
 * validating every field according to `schema` without corrupting numeric or hex `b.str()` fields.
 */
export function fromJsonValue<S extends JsonTarget>(schema: S, json: unknown): Infer<S> {
  return fromJsonNode(unwrapSchema(schema), json) as Infer<S>;
}
