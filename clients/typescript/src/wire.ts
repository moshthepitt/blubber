import {
  addU32,
  allocBytes,
  asUint8Array,
  bufView,
  checkU32,
  checkZeroPadding,
  compareBytes,
  concatBytes,
  decodeUtf8,
  encodeAddress,
  encodeBase58,
  encodeUtf8,
  inRange,
  mulU32,
  readInt,
  readU32LE,
  req,
  toHex,
  writeInt,
  writeU32LE,
  type ReadonlyUint8Array,
} from './codec-primitives.js';
import { prependErrorPath, withPath, type PathSegment } from './errors.js';
import {
  DEFAULT_MAX_DEPTH,
  MAX_DEPTH,
  getMeta,
  none,
  some,
  type AnyKeySchema,
  type AnySchema,
  type EnumLookup,
  type Infer,
  type InferInput,
  type SignedSchema,
  type StructLayout,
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

const NAN64 = 0x7ff8_0000_0000_0000n;
const NAN32 = 0x7fc0_0000;

const encodeKey = (ks: AnyKeySchema, value: unknown): Uint8Array => {
  const out = allocBytes(ks.fixedWidth);
  return writeFixedInto(ks, out, bufView(out), 0, value, 1, true), out;
};

const checkKeyOrder = (a: Uint8Array, ao: number, b: Uint8Array, bo: number, w: number, offset?: number): void => {
  const cmp = compareBytes(a, ao, b, bo, w);
  req(cmp < 0, cmp ? 'UnsortedKeys' : 'DuplicateKey', offset);
};

const checkLength = (actual: number, expected: number, absOffset: number, truncDelta = 0): void => {
  req(actual >= expected, 'Truncated', absOffset + truncDelta);
  req(actual === expected, 'InvalidBoundary', absOffset + expected);
};

const readCount = (bytes: Uint8Array, absOffset: number): number => (
  req(bytes.length >= 4, 'Truncated', absOffset),
  readU32LE(bytes, 0)
);

const isObj = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object';

const encodeTagged = (tag: number, payload: Uint8Array | null, fixedWidth: number | null): Uint8Array => {
  const out = allocBytes(fixedWidth ?? addU32(1, payload ? payload.length : 0));
  out[0] = tag;
  if (payload) out.set(payload, 1);
  return out;
};

function readFixed(
  s: AnySchema,
  bytes: Uint8Array,
  off: number,
  absOff: number,
  sub: number,
  dv: DataView,
  keyOrder = false,
): unknown {
  const kind = s.kind;
  if (isIntSchema(s)) return readInt(bytes, off, s.width, kind === 'signed', keyOrder, dv);
  if (kind === 'bool') return req(bytes[off]! <= 1, 'InvalidBool', absOff), bytes[off] === 1;
  if (kind === 'f32' || kind === 'f64') {
    const f64 = kind === 'f64';
    const at = bytes.byteOffset + off;
    const v = f64 ? dv.getFloat64(at, true) : dv.getFloat32(at, true);
    req(v === v || (f64 ? dv.getBigUint64(at, true) === NAN64 : dv.getUint32(at, true) === NAN32), 'InvalidFloat', absOff);
    return v;
  }
  if (kind === 'address') return encodeBase58(bytes.subarray(off, off + 32));
  if (kind === 'raw') return bytes.slice(off, off + s.fixedWidth!);
  if (kind === 'struct') return decodeFixedFields(getMeta<StructLayout>(s)[0], bytes, off, absOff, sub - 1, dv);
  return decodeNode(s, bytes.subarray(off, off + s.fixedWidth!), absOff, sub, dv);
}

export function decodeFixedFields(
  fields: readonly (readonly [string, AnySchema, number])[],
  bytes: Uint8Array,
  base: number,
  absBase: number,
  sub: number,
  dv = bufView(bytes),
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  let cur = '';
  try {
    for (const [name, fs, rel] of fields) {
      cur = name;
      req(sub > 0, 'DepthExceeded');
      out[name] = readFixed(fs, bytes, base + rel, absBase + rel, sub, dv);
    }
  } catch (e) {
    prependErrorPath(e, cur);
  }
  return out;
}

const allocCount = (count: number, stride: number): Uint8Array => {
  const out = allocBytes(addU32(4, mulU32(count, stride)));
  return writeU32LE(out, 0, count), out;
};

function writeFixedInto(
  schema: AnySchema,
  out: Uint8Array,
  dv: DataView,
  offset: number,
  value: unknown,
  depth: number,
  keyOrder = false,
): void {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return writeFixedInto(schema.wire, out, dv, offset, value, depth, keyOrder);
  if (isIntSchema(schema)) writeInt(out, offset, schema.width, kind === 'signed', value as number | bigint, keyOrder, dv);
  else if (kind === 'bool') (req(typeof value === 'boolean', 'InvalidBool'), (out[offset] = value ? 1 : 0));
  else if (kind === 'f32' || kind === 'f64') {
    req(typeof value === 'number', 'InvalidFloat');
    const f64 = kind === 'f64';
    value !== value
      ? f64
        ? dv.setBigUint64(offset, NAN64, true)
        : dv.setUint32(offset, NAN32, true)
      : f64
        ? dv.setFloat64(offset, value, true)
        : dv.setFloat32(offset, value, true);
  }
  else if (kind === 'address') out.set(encodeAddress(value as string), offset);
  else if (kind === 'raw') {
    const raw = asUint8Array(value as ReadonlyUint8Array | Uint8Array);
    req(raw.length === schema.width, 'InvalidBoundary');
    out.set(raw, offset);
  } else if (kind === 'struct') {
    req(isObj(value));
    const [fixedFields] = getMeta<StructLayout>(schema);
    let cur = '';
    try {
      for (const [name, fs, off] of fixedFields) writeFixedInto(fs, out, dv, offset + off, value[(cur = name)], depth - 1);
    } catch (e) {
      prependErrorPath(e, cur);
    }
  } else out.set(encodeNode(schema, value, depth, false), offset);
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
  for (let at = start; count--; at += stride) {
    const end = readU32LE(bytes, at);
    req(end >= prev && end <= payloadLen, 'InvalidBoundary', absOffset + at);
    prev = end;
  }
  return prev;
}

function decodeElided(
  bytes: Uint8Array,
  dirOffset: number,
  count: number,
  absOffset: number,
  childOrFields: AnySchema | readonly (readonly [string, AnySchema])[],
  sub: number,
  dv: DataView,
  fixedFields?: readonly (readonly [string, AnySchema, number])[],
): Record<string, unknown> | unknown[] {
  if (!count) {
    checkLength(bytes.length, dirOffset, absOffset);
    return fixedFields ? decodeFixedFields(fixedFields, bytes, 0, absOffset, sub, dv) : [];
  }
  const payloadStart = addU32(dirOffset, mulU32(count - 1, 4));
  const rem = bytes.length - dirOffset;
  req(bytes.length >= payloadStart, 'Truncated', absOffset + dirOffset + rem - (rem % 4));
  const payloadLen = bytes.length - payloadStart;
  validateEnds(bytes, dirOffset, count - 1, 4, payloadLen, absOffset);
  const isFields = Array.isArray(childOrFields);
  const out = fixedFields ? decodeFixedFields(fixedFields, bytes, 0, absOffset, sub, dv) : new Array<unknown>(count);
  let seg: PathSegment = 0;
  try {
    for (let i = 0, prev = 0; i < count; i++) {
      const end = i === count - 1 ? payloadLen : readU32LE(bytes, dirOffset + i * 4);
      const f = isFields ? childOrFields[i]! : null;
      seg = f ? f[0] : i;
      (out as Record<PathSegment, unknown>)[seg] = decodeNode(
        f ? f[1] : (childOrFields as AnySchema),
        bytes.subarray(payloadStart + prev, payloadStart + end),
        absOffset + payloadStart + prev,
        sub,
        dv,
      );
      prev = end;
    }
  } catch (e) {
    prependErrorPath(e, seg);
  }
  return out;
}

function encodeElided(
  value: unknown,
  childOrFields: AnySchema | readonly (readonly [string, AnySchema])[],
  sub: number,
  strictKeyOrder: boolean,
): Uint8Array[] {
  const isFields = Array.isArray(childOrFields);
  const count = isFields ? childOrFields.length : (value as unknown[]).length;
  const parts = new Array<Uint8Array>(count);
  const dir = allocBytes(count > 1 ? mulU32(count - 1, 4) : 0);
  let seg: PathSegment = 0;
  try {
    for (let i = 0, end = 0; i < count; i++) {
      const f = isFields ? childOrFields[i]! : null;
      seg = f ? f[0] : i;
      const part = encodeNode(f ? f[1] : (childOrFields as AnySchema), (value as Record<PathSegment, unknown>)[seg], sub, strictKeyOrder);
      parts[i] = part;
      if (i + 1 < count) writeU32LE(dir, i * 4, (end = addU32(end, part.length)));
    }
  } catch (e) {
    prependErrorPath(e, seg);
  }
  return count > 1 ? [dir, ...parts] : parts;
}

export function decodeNode(
  schema: AnySchema,
  bytes: Uint8Array,
  absOffset: number,
  depth: number,
  dv = bufView(bytes),
): unknown {
  const len = bytes.length;
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return decodeNode(schema.wire, bytes, absOffset, depth, dv);

  const sub = depth - 1;
  const fw = schema.fixedWidth;

  if (kind === 'str') return decodeUtf8(bytes, absOffset);

  if (kind === 'byteList' || kind === 'list') {
    const count = readCount(bytes, absOffset);
    const child = kind === 'list' ? schema.child : null;
    const elemWidth = child ? child.fixedWidth : 1;
    if (elemWidth === null) {
      return decodeElided(bytes, 4, count, absOffset, child!, sub, dv);
    }
    const end = addU32(4, mulU32(count, elemWidth));
    checkLength(len, end, absOffset, 4);
    req(!count || sub > 0, 'DepthExceeded');
    if (!child) return bytes.slice(4, end);
    const out = new Array<unknown>(count);
    let i = 0;
    try {
      for (let pos = 4; i < count; i++, pos += elemWidth) out[i] = readFixed(child, bytes, pos, absOffset + pos, sub, dv);
    } catch (e) {
      prependErrorPath(e, i);
    }
    return out;
  }

  if (kind === 'map') {
    const count = readCount(bytes, absOffset);
    if (!count) return checkLength(len, 4, absOffset), schema.as === 'map' ? new Map() : [];
    const ks = schema.key;
    const kw = ks.fixedWidth;
    const vs = schema.value;
    const vw = vs.fixedWidth;
    const stride = addU32(kw, vw ?? 4);
    const ext = addU32(4, mulU32(count, stride));

    if (vw !== null) {
      checkLength(len, ext, absOffset, 4);
    } else {
      req(len >= ext, 'Truncated', absOffset + len - ((len - 4) % stride));
      const payloadLen = len - ext;
      req(validateEnds(bytes, 4 + kw, count, stride, payloadLen, absOffset) === payloadLen, 'InvalidBoundary', absOffset + ext - 4);
    }

    const entries = new Array<[unknown, unknown]>(count);
    let i = 0;
    let col = 0;
    try {
      for (let at = 4; i < count; i++, at += stride) {
        const k = readFixed(ks, bytes, at, absOffset + at, 1, dv, true);
        if (i) checkKeyOrder(bytes, at - stride, bytes, at, kw, absOffset + at);
        entries[i] = [k, 0];
      }
      col = 1;
      i = 0;
      req(sub > 0, 'DepthExceeded');
      for (let prev = 0, at = 4 + kw; i < count; i++, at += stride) {
        const end = vw !== null ? 0 : readU32LE(bytes, at);
        entries[i]![1] =
          vw !== null
            ? readFixed(vs, bytes, at, absOffset + at, sub, dv)
            : decodeNode(vs, bytes.subarray(ext + prev, ext + end), absOffset + ext + prev, sub, dv);
        prev = end;
      }
    } catch (e) {
      prependErrorPath(e, i, col);
    }

    return schema.as === 'map' ? new Map(entries) : entries;
  }

  if (kind === 'option' || kind === 'fixedOption') {
    fw !== null ? checkLength(len, fw, absOffset) : req(len, 'Truncated', absOffset);
    const tag = bytes[0]!;
    if (!tag) {
      fw !== null ? checkZeroPadding(bytes, 1, fw, absOffset) : checkLength(len, 1, absOffset);
      return schema.tagged ? none() : null;
    }
    req(tag === 1, 'InvalidTag', absOffset);
    const cw = schema.child.fixedWidth;
    if (fw === null && cw !== null) checkLength(len - 1, cw, absOffset + 1);
    const decoded = decodeNode(schema.child, bytes.subarray(1), absOffset + 1, sub, dv);
    return schema.tagged ? some(decoded) : decoded;
  }

  if (kind === 'struct') {
    const [fixedFields, varFields, fixedBytes] = getMeta<StructLayout>(schema);
    req(len >= fixedBytes, 'Truncated', absOffset);
    return decodeElided(bytes, fixedBytes, varFields.length, absOffset, varFields, sub, dv, fixedFields);
  }

  if (kind === 'enum') {
    req(len, 'Truncated', absOffset);
    const variant = getMeta<EnumLookup>(schema)[0][bytes[0]!];
    req(variant, 'InvalidTag', absOffset);
    const payload = variant.payload;
    const pw = payload ? payload.fixedWidth : 0;
    const expectedWidth = fw ?? (pw !== null ? addU32(1, pw) : null);
    const payloadEnd =
      expectedWidth !== null ? (checkLength(len, expectedWidth, absOffset, 1), 1 + pw!) : len;
    const decodedPayload = payload
      ? withPath(() => decodeNode(payload, bytes.subarray(1, payloadEnd), absOffset + 1, sub, dv), variant.key)
      : null;
    if (payloadEnd < len) checkZeroPadding(bytes, payloadEnd, len, absOffset);
    return {
      __kind: variant.name,
      ...(payload ? (variant.key !== undefined ? { [variant.key]: decodedPayload } : (decodedPayload as Record<string, unknown>)) : undefined),
    };
  }

  checkLength(len, fw!, absOffset);
  return readFixed(schema, bytes, 0, absOffset, 1, dv);
}

export function encodeNode(schema: AnySchema, value: unknown, depth: number, strictKeyOrder: boolean): Uint8Array {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return encodeNode(schema.wire, value, depth, strictKeyOrder);

  const sub = depth - 1;
  const fw = schema.fixedWidth;
  if (kind === 'str') return encodeUtf8(value as string);

  if (kind === 'byteList') {
    const raw = asUint8Array(value as ReadonlyUint8Array | Uint8Array);
    req(!raw.length || sub > 0, 'DepthExceeded');
    const out = allocCount(raw.length, 1);
    return out.set(raw, 4), out;
  }

  if (kind === 'list') {
    req(Array.isArray(value));
    const count = value.length;
    const child = schema.child;
    const elemWidth = child.fixedWidth;
    if (elemWidth !== null) {
      const out = allocCount(count, elemWidth);
      const dv = bufView(out);
      let i = 0;
      try {
        for (let pos = 4; i < count; i++, pos += elemWidth) writeFixedInto(child, out, dv, pos, value[i], sub);
      } catch (e) {
        prependErrorPath(e, i);
      }
      return out;
    }
    return concatBytes([allocCount(count, 0), ...encodeElided(value, child, sub, strictKeyOrder)]);
  }

  if (kind === 'map') {
    req(isObj(value) && Symbol.iterator in value);
    const ks = schema.key;
    const kw = ks.fixedWidth;
    const vs = schema.value;
    const vw = vs.fixedWidth;
    const rows: [Uint8Array, unknown][] = [];
    let i = 0;
    let col = 0;
    try {
      for (const pair of value as Iterable<readonly [unknown, unknown]>) {
        req(Array.isArray(pair) && pair.length >= 2);
        rows.push([encodeKey(ks, pair[0]), pair[1]]);
        i++;
      }
      col = -1;
      const count = rows.length;
      if (!strictKeyOrder) rows.sort((a, b) => compareBytes(a[0], 0, b[0], 0, kw));
      const stride = addU32(kw, vw ?? 4);
      const out = allocCount(count, stride);
      const dv = bufView(out);
      const parts = vw === null ? [out] : null;
      for (let pos = 4, end = 0, j = 0; j < count; j++, pos += stride) {
        const [k, rv] = rows[j]!;
        i = j;
        col = 0;
        if (j) checkKeyOrder(rows[j - 1]![0], 0, k, 0, kw);
        out.set(k, pos);
        col = 1;
        if (parts) {
          const vb = encodeNode(vs, rv, sub, strictKeyOrder);
          col = -1;
          writeU32LE(out, pos + kw, (end = addU32(end, vb.length)));
          parts.push(vb);
        } else writeFixedInto(vs, out, dv, pos + kw, rv, sub);
      }
      col = -1;
      return parts ? concatBytes(parts) : out;
    } catch (e) {
      if (col >= 0) prependErrorPath(e, i, col);
      throw e;
    }
  }

  if (kind === 'option' || kind === 'fixedOption') {
    const tagged = schema.tagged;
    const t = value as TaggedOption<unknown>;
    const present = tagged
      ? (req(isObj(t) && (t.__option === 'None' || t.__option === 'Some'), 'InvalidTag'), t.__option === 'Some')
      : (req(value !== undefined, 'InvalidSchema', null, 'use null'), value !== null);
    return present
      ? encodeTagged(
          1,
          withPath(() => encodeNode(schema.child, tagged ? (t as { value: unknown }).value : value, sub, strictKeyOrder), tagged ? 'value' : undefined),
          fw,
        )
      : allocBytes(fw ?? 1);
  }

  if (kind === 'struct' && fw === null) {
    const [, varFields, fixedBytes] = getMeta<StructLayout>(schema);
    const fx = allocBytes(fixedBytes);
    writeFixedInto(schema, fx, bufView(fx), 0, value, depth);
    return concatBytes([fx, ...encodeElided(value, varFields, sub, strictKeyOrder)]);
  }

  if (kind === 'enum') {
    const variant = isObj(value) ? getMeta<EnumLookup>(schema)[1].get(value.__kind as string) : undefined;
    req(variant, 'InvalidTag', null, schema.variants.map((v) => v.name).join(', '));
    return encodeTagged(
      variant.tag,
      variant.payload
        ? withPath(() => encodeNode(variant.payload!, variant.key !== undefined ? (value as Record<string, unknown>)[variant.key] : value, sub, strictKeyOrder), variant.key)
        : null,
      fw,
    );
  }

  const out = allocBytes(fw!);
  return writeFixedInto(schema, out, bufView(out), 0, value, depth), out;
}

/** Decode a standalone Format 1 value (without the 12-byte account header). */
export const decodeValue = <S extends AnySchema>(
  schema: S,
  bytes: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): Infer<S> => {
  const raw = asUint8Array(bytes);
  checkU32(raw.length);
  return decodeNode(schema, raw, 0, checkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH, schema.depth)) as Infer<S>;
};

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
  const needle = encodeKey(keySchema, key);
  for (let lo = 0, hi = entries.length - 1; lo <= hi; ) {
    const mid = (lo + hi) >>> 1;
    const cur = entries[mid]![0];
    const cmp = cur === key ? 0 : compareBytes(encodeKey(keySchema, cur), 0, needle, 0, keySchema.fixedWidth);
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
