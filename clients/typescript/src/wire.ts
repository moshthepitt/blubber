import {
  addU32,
  allocBytes,
  asUint8Array,
  checkInt,
  checkU32,
  checkZeroPadding,
  compareBytes,
  concatBytes,
  decodeUtf8,
  encodeAddress,
  encodeBase58,
  encodeU32s,
  encodeUtf8,
  inRange,
  mulU32,
  readFloat,
  readInt,
  readU32LE,
  req,
  toHex,
  writeFloat,
  writeInt,
  writeU32LE,
  type Address,
  type ReadonlyUint8Array,
} from './codec-primitives.js';
import { prependErrorPath, withErrorPath, type PathSegment } from './errors.js';
import {
  DEFAULT_MAX_DEPTH,
  MAX_DEPTH,
  getStructLayout,
  none,
  some,
  type AnyKeySchema,
  type AnySchema,
  type BoolSchema,
  type F32Schema,
  type F64Schema,
  type Infer,
  type InferInput,
  type ResolvedVariantDef,
  type SignedSchema,
  type TaggedOption,
  type UnsignedSchema,
} from './schema.js';

/** Options controlling value and account decoding. */
export interface DecodeOptions {
  /** Maximum container nesting depth (`1..16`, default `8`). */
  readonly maxDepth?: number;
}

/** Options controlling value and account encoding. */
export interface EncodeOptions {
  /** Maximum container nesting depth (`1..16`, default `8`). */
  readonly maxDepth?: number;
  /** If `true`, reject unsorted map entries instead of sorting them canonically before encoding. */
  readonly strictKeyOrder?: boolean;
}

export const checkDepth = (depth: number, schemaDepth = 0): number => (
  req(inRange(depth, 1, MAX_DEPTH) && schemaDepth <= MAX_DEPTH),
  depth
);

const isIntSchema = (
  schema: AnySchema,
): schema is UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> =>
  schema.kind === 'unsigned' || schema.kind === 'signed';

const isScalarSchema = (
  schema: AnySchema,
): schema is
  | UnsignedSchema<number>
  | UnsignedSchema<bigint>
  | SignedSchema<number>
  | SignedSchema<bigint>
  | BoolSchema
  | F32Schema
  | F64Schema => isIntSchema(schema) || schema.kind === 'bool' || schema.kind === 'f32' || schema.kind === 'f64';

const checkLength = (actual: number, expected: number, truncOffset: number, boundOffset: number): void => {
  req(actual >= expected, 'Truncated', truncOffset);
  req(actual === expected, 'InvalidBoundary', boundOffset);
};

const readCount = (bytes: Uint8Array, absOffset: number): number => (
  req(bytes.length >= 4, 'Truncated', absOffset),
  readU32LE(bytes, 0)
);

const isObj = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object';
const enumHint = (variants: readonly ResolvedVariantDef[], withTag?: boolean): string =>
  variants.map((v) => (withTag ? `${v.tag}:${v.name}` : v.name)).join(', ');

const encodeTagged = (tag: number, payload: Uint8Array, fixedWidth: number | null): Uint8Array => {
  const out = allocBytes(fixedWidth ?? addU32(1, payload.length));
  out[0] = tag;
  out.set(payload, 1);
  return out;
};

/** Encode a single `MapKey` into its canonical wire-order bytes. */
export function encodeKey<K extends AnyKeySchema>(keySchema: K, value: InferInput<K>): Uint8Array {
  if (isIntSchema(keySchema)) {
    const out = allocBytes(keySchema.width);
    writeInt(out, 0, keySchema.width, keySchema.kind === 'signed', value as number | bigint, true);
    return out;
  }
  return encodeNode(keySchema, value, 1, false);
}

function readScalar(schema: AnySchema, bytes: Uint8Array, offset: number, absOffset: number): unknown {
  if (isIntSchema(schema)) return readInt(bytes, offset, schema.width, schema.kind === 'signed');
  if (schema.kind === 'bool') {
    const raw = bytes[offset]!;
    req(raw <= 1, 'InvalidBool', absOffset);
    return raw === 1;
  }
  return readFloat(bytes, offset, schema.kind === 'f64', absOffset);
}

function writeFixedInto(
  schema: AnySchema,
  out: Uint8Array,
  offset: number,
  value: unknown,
  depth: number,
  strictKeyOrder: boolean,
): void {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (isIntSchema(schema)) writeInt(out, offset, schema.width, schema.kind === 'signed', value as number | bigint);
  else if (kind === 'bool') (req(typeof value === 'boolean', 'InvalidBool'), (out[offset] = value ? 1 : 0));
  else if (kind === 'f32' || kind === 'f64') writeFloat(out, offset, kind === 'f64', value as number);
  else out.set(encodeNode(schema, value, depth, strictKeyOrder), offset);
}

function validateEnds(
  bytes: Uint8Array,
  start: number,
  count: number,
  stride: number,
  payloadLen: number,
  absOffset: number,
): number {
  let prev = 0;
  for (let i = 0, at = start; i < count; i++, at += stride) {
    const end = readU32LE(bytes, at);
    req(end >= prev && end <= payloadLen, 'InvalidBoundary', absOffset + at);
    prev = end;
  }
  return prev;
}

function decodeElided<T>(
  bytes: Uint8Array,
  dirOffset: number,
  count: number,
  absOffset: number,
  onItem: (slice: Uint8Array, itemOffset: number, index: number) => T,
): T[] {
  if (!count) return checkLength(bytes.length, dirOffset, absOffset, absOffset + dirOffset), [];
  const payloadStart = addU32(dirOffset, mulU32(count - 1, 4));
  req(bytes.length >= payloadStart, 'Truncated', absOffset + dirOffset + Math.floor((bytes.length - dirOffset) / 4) * 4);
  const payloadLen = bytes.length - payloadStart;
  validateEnds(bytes, dirOffset, count - 1, 4, payloadLen, absOffset);
  const out = new Array<T>(count);
  for (let i = 0, prev = 0; i < count; i++) {
    const end = i === count - 1 ? payloadLen : readU32LE(bytes, dirOffset + i * 4);
    out[i] = onItem(bytes.subarray(payloadStart + prev, payloadStart + end), absOffset + payloadStart + prev, i);
    prev = end;
  }
  return out;
}

export function decodeFixedFields(
  fixedFields: readonly (readonly [string, AnySchema, number])[],
  bytes: Uint8Array,
  absBase: number,
  sub: number,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [name, fieldSchema, offset] of fixedFields) {
    out[name] = withErrorPath(
      () => decodeNode(fieldSchema, bytes.subarray(offset, offset + fieldSchema.fixedWidth!), absBase + offset, sub),
      name,
    );
  }
  return out;
}

function encodeElided(
  count: number,
  encodeAt: (index: number) => readonly [PathSegment, AnySchema, unknown],
  sub: number,
  strictKeyOrder: boolean,
): Uint8Array[] {
  const parts = new Array<Uint8Array>(count);
  const dir = allocBytes(count > 1 ? mulU32(count - 1, 4) : 0);
  for (let i = 0, end = 0; i < count; i++) {
    const [seg, fieldSchema, val] = encodeAt(i);
    const part = withErrorPath(() => encodeNode(fieldSchema, val, sub, strictKeyOrder), seg);
    parts[i] = part;
    if (i + 1 < count) writeU32LE(dir, i * 4, (end = addU32(end, part.length)));
  }
  return count > 1 ? [dir, ...parts] : parts;
}

export function decodeNode(schema: AnySchema, bytes: Uint8Array, absOffset: number, depth: number): unknown {
  checkU32(bytes.length);
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return decodeNode(schema.wire, bytes, absOffset, depth);

  const sub = depth - 1;
  const fixedWidth = schema.fixedWidth;
  if (kind === 'str') return decodeUtf8(bytes, absOffset);
  if (fixedWidth !== null && kind !== 'struct' && kind !== 'enum' && kind !== 'fixedOption') {
    checkLength(bytes.length, fixedWidth, absOffset, absOffset + fixedWidth);
  }
  if (isScalarSchema(schema)) return readScalar(schema, bytes, 0, absOffset);
  if (kind === 'address') return encodeBase58(bytes) as unknown as Address;
  if (kind === 'raw') return bytes.slice();

  if (kind === 'byteList' || kind === 'list') {
    const count = readCount(bytes, absOffset);
    const child = kind === 'list' ? schema.child : null;
    const elemWidth = child ? child.fixedWidth : 1;
    if (elemWidth === null) {
      return decodeElided(bytes, 4, count, absOffset, (slice, itemOffset, i) =>
        withErrorPath(() => decodeNode(child!, slice, itemOffset, sub), i),
      );
    }
    const end = addU32(4, mulU32(count, elemWidth));
    checkLength(bytes.length, end, absOffset + 4, absOffset + end);
    if (!child) return req(!count || sub > 0, 'DepthExceeded'), bytes.slice(4, end);
    if (!count) return [];
    req(sub > 0, 'DepthExceeded');
    const out = new Array<unknown>(count);
    const scalar = isScalarSchema(child);
    let i = 0;
    try {
      for (let pos = 4; i < count; i++, pos += elemWidth) {
        out[i] = scalar
          ? readScalar(child, bytes, pos, absOffset + pos)
          : decodeNode(child, bytes.subarray(pos, pos + elemWidth), absOffset + pos, sub);
      }
    } catch (error) {
      prependErrorPath(error, i);
    }
    return out;
  }

  if (kind === 'map') {
    const count = readCount(bytes, absOffset);
    if (!count) return checkLength(bytes.length, 4, absOffset, absOffset + 4), schema.as === 'map' ? new Map() : [];
    const keySchema = schema.key;
    const keyWidth = keySchema.fixedWidth;
    const valSchema = schema.value;
    const valWidth = valSchema.fixedWidth;
    const stride = addU32(keyWidth, valWidth ?? 4);
    const ext = addU32(4, mulU32(count, stride));

    if (valWidth !== null) {
      checkLength(bytes.length, ext, absOffset + 4, absOffset + ext);
    } else {
      req(bytes.length >= ext, 'Truncated', absOffset + bytes.length - ((bytes.length - 4) % stride));
      const payloadLen = bytes.length - ext;
      req(validateEnds(bytes, 4 + keyWidth, count, stride, payloadLen, absOffset) === payloadLen, 'InvalidBoundary', absOffset + ext - 4);
    }

    const entries = new Array<[unknown, unknown]>(count);
    for (let i = 0, at = 4; i < count; i++, at += stride) {
      entries[i] = [
        withErrorPath(() => {
          const k = isIntSchema(keySchema)
            ? readInt(bytes, at, keySchema.width, keySchema.kind === 'signed', true)
            : decodeNode(keySchema, bytes.subarray(at, at + keyWidth), absOffset + at, 1);
          if (i > 0) {
            const cmp = compareBytes(bytes, at - stride, bytes, at, keyWidth);
            req(cmp < 0, cmp ? 'UnsortedKeys' : 'DuplicateKey', absOffset + at);
          }
          return k;
        }, i, 0),
        0,
      ];
    }

    for (let i = 0, prevEnd = 0; i < count; i++) {
      const at = 4 + i * stride + keyWidth;
      const start = valWidth !== null ? at : ext + prevEnd;
      const end = valWidth !== null ? at + valWidth : ext + (prevEnd = readU32LE(bytes, at));
      entries[i]![1] = withErrorPath(() => decodeNode(valSchema, bytes.subarray(start, end), absOffset + start, sub), i, 1);
    }

    return schema.as === 'map' ? new Map(entries) : entries;
  }

  if (kind === 'option' || kind === 'fixedOption') {
    fixedWidth !== null ? checkLength(bytes.length, fixedWidth, absOffset, absOffset + fixedWidth) : req(bytes.length, 'Truncated', absOffset);
    const tag = bytes[0]!;
    if (!tag) {
      fixedWidth !== null ? checkZeroPadding(bytes, 1, fixedWidth, absOffset) : checkLength(bytes.length, 1, absOffset, absOffset + 1);
      return schema.tagged ? none() : null;
    }
    req(tag === 1, 'InvalidTag', absOffset);
    const child = schema.child;
    if (fixedWidth === null && child.fixedWidth !== null) {
      checkLength(bytes.length, addU32(1, child.fixedWidth), absOffset + 1, absOffset + 1 + child.fixedWidth);
    }
    const decoded = decodeNode(child, bytes.subarray(1), absOffset + 1, sub);
    return schema.tagged ? some(decoded) : decoded;
  }

  if (kind === 'struct') {
    const [fixedFields, varFields, fixedBytes] = getStructLayout(schema);
    req(bytes.length >= fixedBytes, 'Truncated', absOffset);
    const out = decodeFixedFields(fixedFields, bytes, absOffset, sub);
    decodeElided(bytes, fixedBytes, varFields.length, absOffset, (slice, itemOffset, index) => {
      const [name, fieldSchema] = varFields[index]!;
      out[name] = withErrorPath(() => decodeNode(fieldSchema, slice, itemOffset, sub), name);
    });
    return out;
  }

  req(bytes.length, 'Truncated', absOffset);
  const tag = bytes[0]!;
  const variants = schema.variants;
  const variant = variants.find((entry) => entry.tag === tag);
  req(variant, 'InvalidTag', absOffset, `tag ${tag}; valid: ${enumHint(variants, true)}`);
  const payload = variant.payload;
  const payloadWidth = payload ? payload.fixedWidth : 0;
  const expectedWidth = fixedWidth ?? (payloadWidth !== null ? addU32(1, payloadWidth) : null);
  const end =
    expectedWidth !== null
      ? (checkLength(bytes.length, expectedWidth, absOffset + 1, absOffset + expectedWidth), 1 + payloadWidth!)
      : bytes.length;
  const decodedPayload = payload
    ? withErrorPath(() => decodeNode(payload, bytes.subarray(1, end), absOffset + 1, sub), variant.key)
    : null;
  if (end < bytes.length) checkZeroPadding(bytes, end, bytes.length, absOffset);
  return {
    __kind: variant.name,
    ...(payload ? (variant.key !== undefined ? { [variant.key]: decodedPayload } : (decodedPayload as Record<string, unknown>)) : undefined),
  };
}

export function encodeNode(schema: AnySchema, value: unknown, depth: number, strictKeyOrder: boolean): Uint8Array {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return encodeNode(schema.wire, value, depth, strictKeyOrder);

  const sub = depth - 1;
  if (isScalarSchema(schema)) {
    const out = allocBytes(schema.fixedWidth!);
    writeFixedInto(schema, out, 0, value, depth, strictKeyOrder);
    return out;
  }
  if (kind === 'address') return encodeAddress(value as string);
  if (kind === 'raw') {
    const raw = asUint8Array(value as ReadonlyUint8Array | Uint8Array);
    req(raw.length === schema.width, 'InvalidBoundary');
    return raw.slice();
  }
  if (kind === 'str') return encodeUtf8(value as string);

  if (kind === 'byteList') {
    const raw = asUint8Array(value as ReadonlyUint8Array | Uint8Array);
    req(!raw.length || sub > 0, 'DepthExceeded');
    return concatBytes([encodeU32s(raw.length), raw]);
  }

  if (kind === 'list') {
    req(Array.isArray(value));
    const count = value.length;
    const child = schema.child;
    const elemWidth = child.fixedWidth;
    if (elemWidth !== null) {
      const out = allocBytes(addU32(4, mulU32(count, elemWidth)));
      writeU32LE(out, 0, count);
      let i = 0;
      try {
        for (let pos = 4; i < count; i++, pos += elemWidth) writeFixedInto(child, out, pos, value[i], sub, strictKeyOrder);
      } catch (error) {
        prependErrorPath(error, i);
      }
      return out;
    }
    return concatBytes([encodeU32s(count), ...encodeElided(count, (i) => [i, child, value[i]], sub, strictKeyOrder)]);
  }

  if (kind === 'map') {
    req(isObj(value) && Symbol.iterator in value);
    const keySchema = schema.key;
    const keyWidth = keySchema.fixedWidth;
    const valSchema = schema.value;
    const valWidth = valSchema.fixedWidth;
    const rows: [Uint8Array, unknown][] = [];
    let idx = 0;
    for (const pair of value as Iterable<readonly [unknown, unknown]>) {
      withErrorPath(() => {
        req(Array.isArray(pair) && pair.length >= 2);
        rows.push([encodeKey(keySchema, pair[0] as never), pair[1]]);
      }, idx++, 0);
    }
    const count = rows.length;
    if (!strictKeyOrder) rows.sort((a, b) => compareBytes(a[0], 0, b[0], 0, keyWidth));
    const head: Uint8Array[] = [encodeU32s(count)];
    const tail: Uint8Array[] = [];
    for (let i = 0, end = 0; i < count; i++) {
      const [kb, rv] = rows[i]!;
      if (i > 0) {
        const cmp = compareBytes(rows[i - 1]![0], 0, kb, 0, keyWidth);
        if (cmp >= 0) withErrorPath(() => req(false, cmp ? 'UnsortedKeys' : 'DuplicateKey'), i, 0);
      }
      const vb = withErrorPath(() => encodeNode(valSchema, rv, sub, strictKeyOrder), i, 1);
      head.push(kb, valWidth !== null ? vb : encodeU32s((end = addU32(end, vb.length))));
      if (valWidth === null) tail.push(vb);
    }
    return concatBytes([...head, ...tail]);
  }

  if (kind === 'option' || kind === 'fixedOption') {
    const fw = schema.fixedWidth;
    const tagged = schema.tagged;
    const t = value as TaggedOption<unknown>;
    const present = tagged
      ? (req(isObj(t) && (t.__option === 'None' || t.__option === 'Some'), 'InvalidTag'), t.__option === 'Some')
      : (req(value !== undefined, 'InvalidSchema', null, 'use null'), value !== null);
    return present
      ? encodeTagged(
          1,
          withErrorPath(
            () => encodeNode(schema.child, tagged ? (t as { value: unknown }).value : value, sub, strictKeyOrder),
            tagged ? 'value' : undefined,
          ),
          fw,
        )
      : allocBytes(fw ?? 1);
  }

  if (kind === 'struct') {
    req(isObj(value));
    const [fixedFields, varFields, fixedBytes] = getStructLayout(schema);
    const fx = allocBytes(fixedBytes);
    for (const [name, fieldSchema, offset] of fixedFields) {
      withErrorPath(() => writeFixedInto(fieldSchema, fx, offset, value[name], sub, strictKeyOrder), name);
    }
    return varFields.length
      ? concatBytes([fx, ...encodeElided(varFields.length, (i) => [varFields[i]![0], varFields[i]![1], value[varFields[i]![0]]], sub, strictKeyOrder)])
      : fx;
  }

  const variants = schema.variants;
  const kindName = isObj(value) ? value.__kind : undefined;
  const variant = variants.find((entry) => entry.name === kindName);
  req(variant, 'InvalidTag', null, `${JSON.stringify(kindName)}; valid: ${enumHint(variants)}`);
  if (!variant.payload) return encodeTagged(variant.tag, allocBytes(0), schema.fixedWidth);
  return encodeTagged(
    variant.tag,
    withErrorPath(
      () => encodeNode(variant.payload!, variant.key !== undefined ? (value as Record<string, unknown>)[variant.key] : value, sub, strictKeyOrder),
      variant.key,
    ),
    schema.fixedWidth,
  );
}

/** Decode a standalone Format 1 value (without the 12-byte account header). */
export const decodeValue = <S extends AnySchema>(
  schema: S,
  bytes: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): Infer<S> =>
  decodeNode(schema, asUint8Array(bytes), 0, checkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH, schema.depth)) as Infer<S>;

/** Encode a standalone Format 1 value (without the 12-byte account header). */
export const encodeValue = <S extends AnySchema>(
  schema: S,
  value: InferInput<S>,
  opts?: EncodeOptions,
): Uint8Array =>
  encodeNode(schema, value, checkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH, schema.depth), !!opts?.strictKeyOrder);

function mapIndex<K extends AnyKeySchema, V>(
  entries: readonly (readonly [Infer<K>, V])[],
  key: InferInput<K>,
  keySchema: K,
): number {
  const kind = keySchema.kind;
  const scalar = isIntSchema(keySchema) || kind === 'bool';
  const needle = scalar
    ? (kind === 'bool' ? req(typeof key === 'boolean', 'InvalidBool') : checkInt(keySchema.width, kind === 'signed', key), null)
    : encodeKey(keySchema, key);
  const kw = keySchema.fixedWidth;
  for (let lo = 0, hi = entries.length - 1; lo <= hi; ) {
    const mid = (lo + hi) >>> 1;
    const cur = entries[mid]![0];
    const cmp = scalar
      ? cur === key
        ? 0
        : (cur as number | bigint) < (key as number | bigint)
          ? -1
          : 1
      : kind === 'address' && cur === key
        ? 0
        : compareBytes(encodeKey(keySchema, cur as InferInput<K>), 0, needle!, 0, kw);
    if (!cmp) return mid;
    cmp < 0 ? (lo = mid + 1) : (hi = mid - 1);
  }
  return -1;
}

/** Binary-search a sorted decoded map entry array in `O(log n)` time using `keySchema`'s canonical wire order. */
export const mapGet = <K extends AnyKeySchema, V>(
  entries: readonly (readonly [Infer<K>, V])[],
  key: InferInput<K>,
  keySchema: K,
): V | undefined => entries[mapIndex(entries, key, keySchema)]?.[1];

/** Check whether `key` exists in a sorted decoded map entry array in `O(log n)` time. */
export const mapHas = <K extends AnyKeySchema, V>(
  entries: readonly (readonly [Infer<K>, V])[],
  key: InferInput<K>,
  keySchema: K,
): boolean => mapIndex(entries, key, keySchema) >= 0;

/** `JSON.stringify` replacer converting `bigint` to decimal strings, `Uint8Array` to hex, and `Map` to `[k, v][]`. */
export const blubberJsonReplacer = (_key: string, value: unknown): unknown =>
  typeof value === 'bigint'
    ? `${value}`
    : value instanceof Uint8Array
      ? toHex(value)
      : value instanceof Map
        ? [...value]
        : value;
