import {
  addU32,
  asUint8Array,
  bufView,
  checkU32,
  checkZeroPadding,
  compareBytes,
  decodeUtf8,
  encodeAddress,
  encodeBase58,
  hasOwn,
  inRange,
  isObj,
  mulU32,
  readInt,
  readU32LE,
  req,
  toHex,
  utf8Encode,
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

const encodeKey = (ks: AnyKeySchema, value: unknown): Uint8Array => {
  const out = new Uint8Array(ks.fixedWidth);
  return walkEncode(ks, value, out, 0, 1, false, undefined, true), out;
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

const own = (obj: Record<string, unknown>, key: string): unknown => (req(hasOwn(obj, key)), obj[key]);

export type MapQueue = [Uint8Array, unknown][][];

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
  if (isIntSchema(s)) return readInt(bytes, off, s.width, kind === 'signed', keyOrder);
  if (kind === 'bool') return req(bytes[off]! <= 1, 'InvalidBool', absOff), bytes[off] === 1;
  if (kind === 'f32' || kind === 'f64') {
    const f64 = kind === 'f64';
    const v = dv[f64 ? 'getFloat64' : 'getFloat32'](bytes.byteOffset + off, true);
    req(v === v || (f64 ? !readU32LE(bytes, off) && readU32LE(bytes, off + 4) === 0x7ff8_0000 : readU32LE(bytes, off) === 0x7fc0_0000), 'InvalidFloat', absOff);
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
  for (const [name, fs, rel] of fields) {
    out[name] = withPath(() => (req(sub > 0, 'DepthExceeded'), readFixed(fs, bytes, base + rel, absBase + rel, sub, dv)), name);
  }
  return out;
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
  req(bytes.length >= payloadStart, 'Truncated', absOffset + bytes.length - ((bytes.length - dirOffset) % 4));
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
    if (elemWidth === null) return decodeElided(bytes, 4, count, absOffset, child!, sub, dv);
    const end = addU32(4, mulU32(count, elemWidth));
    checkLength(len, end, absOffset, 4);
    req(!count || sub > 0, 'DepthExceeded');
    if (!child) return bytes.slice(4, end);
    const out = new Array<unknown>(count);
    for (let i = 0, pos = 4; i < count; i++, pos += elemWidth) {
      out[i] = withPath(() => readFixed(child, bytes, pos, absOffset + pos, sub, dv), i);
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
    const decoded = withPath(
      () => decodeNode(schema.child, bytes.subarray(1), absOffset + 1, sub, dv),
      schema.tagged ? 'value' : undefined,
    );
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

/**
 * Unified two-pass encoder walker:
 * - Pass 1 (`out === null`): validates & measures exact Format 1 byte length with zero output allocation.
 * - Pass 2 (`out !== null`): writes directly into pre-allocated `out` at cursor `at`, returning end cursor.
 */
export function walkEncode(
  rootSchema: AnySchema,
  rootValue: unknown,
  out: Uint8Array | null,
  startAt: number,
  rootDepth: number,
  strictKeyOrder: boolean,
  maps?: MapQueue,
  rootKeyOrder = false,
): number {
  const dv = out ? bufView(out) : null;
  const put32 = (o: number, v: number) => out && writeU32LE(out, o, v);

  const walkElided = (
    dir: number,
    count: number,
    childOrFields: AnySchema | readonly (readonly [string, AnySchema])[],
    value: unknown,
    sub: number,
    elide: boolean,
    fixedFields?: readonly (readonly [string, AnySchema, number])[],
    baseAt = 0,
  ): number => {
    const isFields = Array.isArray(childOrFields);
    let cur = addU32(dir, elide && count > 1 ? mulU32(count - 1, 4) : 0);
    const base = cur;
    let seg: PathSegment = 0;
    try {
      if (fixedFields) {
        for (const [n, fs, off] of fixedFields) walk(fs, own(value as Record<string, unknown>, (seg = n)), baseAt + off, sub);
      }
      for (let i = 0; i < count; i++) {
        const f = isFields ? childOrFields[i]! : null;
        seg = f ? f[0] : i;
        cur = walk(
          f ? f[1] : (childOrFields as AnySchema),
          f ? own(value as Record<string, unknown>, f[0]) : (value as unknown[])[i],
          cur,
          sub,
        );
        if (elide && i + 1 < count) put32(dir + i * 4, cur - base);
      }
    } catch (e) {
      prependErrorPath(e, seg);
    }
    return cur;
  };

  const walk = (schema: AnySchema, value: unknown, at: number, depth: number, keyOrder = false): number => {
    req(depth > 0, 'DepthExceeded');
    const kind = schema.kind;
    if (kind === 'custom') return walk(schema.wire, value, at, depth, keyOrder);

    const sub = depth - 1;
    const fw = schema.fixedWidth;

    if (kind === 'str') return addU32(at, utf8Encode(value as string, out, at));

    if (kind === 'byteList') {
      const raw = asUint8Array(value as ReadonlyUint8Array | Uint8Array);
      req(!raw.length || sub > 0, 'DepthExceeded');
      put32(at, raw.length);
      out?.set(raw, at + 4);
      return addU32(at, addU32(4, raw.length));
    }

    if (kind === 'list') {
      req(Array.isArray(value));
      put32(at, value.length);
      return walkElided(at + 4, value.length, schema.child, value, sub, schema.child.fixedWidth === null);
    }

    if (kind === 'map') {
      const ks = schema.key;
      const kw = ks.fixedWidth;
      const vs = schema.value;
      const vw = vs.fixedWidth;
      let rows: [Uint8Array, unknown][];
      let i = 0;
      let col = 0;
      try {
        if (out) rows = maps!.shift()!;
        else {
          req(isObj(value) && Symbol.iterator in value);
          rows = [];
          for (const pair of value as Iterable<readonly [unknown, unknown]>) {
            req(Array.isArray(pair) && pair.length >= 2);
            rows.push([encodeKey(ks, pair[0]), pair[1]]);
            i++;
          }
          col = -1;
          if (!strictKeyOrder) rows.sort((a, b) => compareBytes(a[0], 0, b[0], 0, kw));
          maps?.push(rows);
        }
        const count = rows.length;
        const stride = addU32(kw, vw ?? 4);
        put32(at, count);
        let pos = at + 4;
        let cur = addU32(pos, mulU32(count, stride));
        const base = cur;
        for (i = 0; i < count; i++, pos += stride) {
          const [k, rv] = rows[i]!;
          col = 0;
          if (!out && i) checkKeyOrder(rows[i - 1]![0], 0, k, 0, kw);
          out?.set(k, pos);
          col = 1;
          if (vw !== null) walk(vs, rv, pos + kw, sub);
          else put32(pos + kw, (cur = walk(vs, rv, cur, sub)) - base);
        }
        col = -1;
        return cur;
      } catch (e) {
        if (col >= 0) prependErrorPath(e, i, col);
        throw e;
      }
    }

    if (kind === 'option' || kind === 'fixedOption') {
      const tagged = schema.tagged;
      const t = value as TaggedOption<unknown>;
      const present = tagged
        ? (req(isObj(t) && hasOwn(t, '__option') && (t.__option === 'None' || t.__option === 'Some'), 'InvalidTag'), t.__option === 'Some')
        : (req(value !== undefined, 'InvalidSchema', null, 'use null'), value !== null);
      if (!present) return addU32(at, fw ?? 1);
      if (out) out[at] = 1;
      const end = withPath(
        () => walk(schema.child, tagged ? own(t as unknown as Record<string, unknown>, 'value') : value, at + 1, sub),
        tagged ? 'value' : undefined,
      );
      return fw !== null ? addU32(at, fw) : end;
    }

    if (kind === 'struct') {
      req(isObj(value) && !Array.isArray(value));
      const [fixedFields, varFields, fixedBytes] = getMeta<StructLayout>(schema);
      return walkElided(addU32(at, fixedBytes), varFields.length, varFields, value, sub, true, fixedFields, at);
    }

    if (kind === 'enum') {
      const variant = isObj(value) && hasOwn(value, '__kind') ? getMeta<EnumLookup>(schema)[1].get(value.__kind as string) : undefined;
      req(variant, 'InvalidTag', null, schema.variants.map((v) => v.name).join(', '));
      if (out) out[at] = variant.tag;
      const end = variant.payload
        ? withPath(
            () => walk(variant.payload!, variant.key !== undefined ? own(value as Record<string, unknown>, variant.key) : value, at + 1, sub),
            variant.key,
          )
        : addU32(at, 1);
      return fw !== null ? addU32(at, fw) : end;
    }

    if (isIntSchema(schema)) writeInt(out, at, schema.width, kind === 'signed', value as number | bigint, keyOrder);
    else if (kind === 'bool') (req(typeof value === 'boolean', 'InvalidBool'), out && (out[at] = +value));
    else if (kind === 'f32' || kind === 'f64') {
      req(typeof value === 'number', 'InvalidFloat');
      if (out) {
        const f64 = kind === 'f64';
        if (value !== value) (f64 && writeU32LE(out, at, 0), writeU32LE(out, at + (f64 ? 4 : 0), f64 ? 0x7ff8_0000 : 0x7fc0_0000));
        else dv![f64 ? 'setFloat64' : 'setFloat32'](out.byteOffset + at, value, true);
      }
    } else {
      const raw = kind === 'address' ? encodeAddress(value as string) : asUint8Array(value as ReadonlyUint8Array | Uint8Array);
      req(raw.length === fw, 'InvalidBoundary');
      out?.set(raw, at);
    }
    return addU32(at, fw!);
  };

  return walk(rootSchema, rootValue, startAt, rootDepth, rootKeyOrder);
}

export function encodeNode(
  schema: AnySchema,
  value: unknown,
  depth: number,
  strictKeyOrder: boolean,
  disc?: Uint8Array,
  target?: Uint8Array,
  offset = 0,
  storageLen?: number,
): Uint8Array<ArrayBuffer> {
  const hdr = disc ? 12 : 0;
  const maps: MapQueue = [];
  const usedLen = addU32(hdr, walkEncode(schema, value, null, 0, depth, strictKeyOrder, maps));
  const out = target ?? new Uint8Array(checkU32(storageLen ?? usedLen));
  req(inRange(offset, 0, out.length - usedLen), 'Capacity', target ? offset : null);
  const frame = target ? out.subarray(offset, offset + usedLen).fill(0) : out;
  if (disc) (frame.set(disc), writeU32LE(frame, 8, usedLen));
  req(walkEncode(schema, value, frame, hdr, depth, strictKeyOrder, maps) === usedLen, 'InvalidBoundary');
  return out as Uint8Array<ArrayBuffer>;
}

/** Decode a standalone Format 1 value (without the 12-byte account header) from a private snapshot. */
export const decodeValue = <S extends AnySchema>(
  schema: S,
  bytes: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): Infer<S> => {
  const raw = asUint8Array(bytes).slice();
  checkU32(raw.length);
  return decodeNode(schema, raw, 0, checkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH, schema.depth)) as Infer<S>;
};

/** Encode a standalone Format 1 value (without the 12-byte account header) via two-pass measure + write. */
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
