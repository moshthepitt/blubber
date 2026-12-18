import { base58 } from '@scure/base';
import {
  BlubberError,
  decodeValue,
  encodeValue,
  type AccountSchema,
  type Address,
  type AnyKeySchema,
  type AnySchema,
  type BlubberErrorKind,
  type DecodeOptions,
  type DecodeResult,
  type FieldMap,
  type Infer,
  type InferInput,
  type MapMode,
  type MapSchema,
  type ReadonlyUint8Array,
  type StructOut,
  type StructSchema,
} from './index.js';
import type { F32Schema, F64Schema, ListSchema, SignedSchema, UnsignedSchema } from './schema.js';

const SIGN_BIT_64 = 1n << 63n;
const U64_LIM = 1n << 64n;
const CANONICAL_NAN_F64 = 0x7ff8_0000_0000_0000n;
const CANONICAL_NAN_F32 = 0x7fc0_0000;
const UTF8_DECODER = /* @__PURE__ */ new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const IS_LE = /* @__PURE__ */ new Uint8Array(new Uint16Array([1]).buffer)[0] === 1;

const U32_MAX = 0xffff_ffff;

/** TypedArray type returned by `ListView.typedArray()` for primitive numeric element schemas. */
export type TypedArrayFor<T extends AnySchema> = T extends UnsignedSchema<number, 1>
  ? Uint8Array
  : T extends UnsignedSchema<number, 2>
    ? Uint16Array
    : T extends UnsignedSchema<number, 4>
      ? Uint32Array
      : T extends UnsignedSchema<bigint, 8>
        ? BigUint64Array
        : T extends SignedSchema<number, 1>
          ? Int8Array
          : T extends SignedSchema<number, 2>
            ? Int16Array
            : T extends SignedSchema<number, 4>
              ? Int32Array
              : T extends SignedSchema<bigint, 8>
                ? BigInt64Array
                : T extends F32Schema
                  ? Float32Array
                  : T extends F64Schema
                    ? Float64Array
                    : never;

/** Lazy zero-copy view type returned by `viewValue` / `StructView.get` / `ListView.get` / `MapView.get`. */
export type ValueView<S> = S extends { readonly kind: 'custom'; readonly wire: infer W }
  ? ValueView<W>
  : S extends { readonly kind: 'struct'; readonly fields: infer F extends FieldMap }
    ? StructView<F>
    : S extends { readonly kind: 'list'; readonly child: infer T extends AnySchema }
      ? ListView<T>
      : S extends { readonly kind: 'map'; readonly key: infer K extends AnyKeySchema; readonly value: infer V extends AnySchema }
        ? MapView<K, V>
        : S extends { readonly kind: 'byteList' }
          ? Uint8Array
          : Infer<S>;

/** Zero-copy view over a Format 1 struct payload. */
export interface StructView<F extends FieldMap = FieldMap> {
  readonly bytes: Uint8Array;
  /** Lazily read a single fixed or variable field in `O(1)` without decoding sibling fields. */
  get<K extends keyof F & string>(field: K): ValueView<F[K]>;
  /** Return a zero-copy raw wire `Uint8Array` subarray for any field in `O(1)`. */
  slice<K extends keyof F & string>(field: K): Uint8Array;
  /** Materialise the entire struct into a plain JavaScript object. */
  toObject(): StructOut<F>;
}

/** Zero-copy view over a Format 1 account buffer (12-byte header + root struct). */
export interface AccountView<F extends FieldMap = FieldMap> extends StructView<F> {
  readonly usedLen: number;
  readonly storageLen: number;
  readonly spareLen: number;
}

/** Zero-copy view over a Format 1 `List<T>` payload. */
export interface ListView<T extends AnySchema = AnySchema> extends Iterable<ValueView<T>> {
  readonly bytes: Uint8Array;
  readonly len: number;
  /** Lazily read element `index` in `O(1)` without decoding other elements. */
  get(index: number): ValueView<T>;
  /** Return a zero-copy raw wire `Uint8Array` subarray for element `index` in `O(1)`. */
  slice(index: number): Uint8Array;
  /**
   * Return a zero-copy `TypedArray` view over contiguous fixed-width numeric elements (`u8`..`u64`, `i8`..`i64`, `f32`, `f64`).
   * Throws `BlubberError('InvalidSchema')` for non-numeric elements (`u128`, `i128`, `bool`, `Address`, structs, variable types).
   * Falls back to an aligned copy only if `byteOffset` is not aligned to the element width (or on big-endian hosts).
   * Note: for `f32`/`f64`, this validates every element for canonical NaN bit patterns (`InvalidFloat`) before returning the view.
   */
  typedArray(): TypedArrayFor<T>;
  /** Materialise all elements into a plain JavaScript array. */
  toArray(): readonly Infer<T>[];
}

/** Zero-copy view over a Format 1 `Map<K, V>` payload with `O(log n)` raw-wire binary search. */
export interface MapView<K extends AnyKeySchema = AnyKeySchema, V extends AnySchema = AnySchema>
  extends Iterable<readonly [Infer<K>, ValueView<V>]> {
  readonly bytes: Uint8Array;
  readonly len: number;
  /** Look up `key` via `O(log n)` binary search directly on raw wire bytes (zero decode of unrelated entries). */
  get(key: InferInput<K>): ValueView<V> | undefined;
  /** Check whether `key` exists via `O(log n)` raw-wire binary search. */
  has(key: InferInput<K>): boolean;
  /** Decode only the key at sorted index `index` in `O(1)`. */
  keyAt(index: number): Infer<K>;
  /** Lazily view only the value at sorted index `index` in `O(1)`. */
  valueAt(index: number): ValueView<V>;
  /** Read `[key, valueView]` at sorted index `index` in `O(1)`. */
  at(index: number): readonly [Infer<K>, ValueView<V>];
  /** Read the smallest-key entry (`index 0`) in `O(1)`, or `undefined` if empty. */
  first(): readonly [Infer<K>, ValueView<V>] | undefined;
  /** Read the largest-key entry (`index len - 1`) in `O(1)`, or `undefined` if empty. */
  last(): readonly [Infer<K>, ValueView<V>] | undefined;
  /** Iterate sorted keys lazily. */
  keys(): IterableIterator<Infer<K>>;
  /** Iterate sorted `[key, valueView]` pairs lazily. */
  entries(): IterableIterator<readonly [Infer<K>, ValueView<V>]>;
}

function req(cond: unknown, kind: BlubberErrorKind = 'InvalidSchema', offset: number | null = null): asserts cond {
  if (!cond) throw new BlubberError(kind, offset);
}

const asBytes = (input: ReadonlyUint8Array | Uint8Array): Uint8Array => {
  req(input instanceof Uint8Array);
  return input.constructor === Uint8Array
    ? (input as Uint8Array)
    : new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
};

const readU32 = (b: Uint8Array, o: number): number =>
  (b[o]! | (b[o + 1]! << 8) | (b[o + 2]! << 16) | (b[o + 3]! << 24)) >>> 0;

const cmpBytes = (a: Uint8Array, ao: number, b: Uint8Array, bo: number, len: number): number => {
  for (let i = 0; i < len; i++) {
    const x = a[ao + i]!;
    const y = b[bo + i]!;
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
};

const isInt = (
  s: AnySchema,
): s is UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> =>
  s.kind === 'unsigned' || s.kind === 'signed';

function checkInt(w: 1 | 2 | 4 | 8 | 16, signed: boolean, v: unknown): void {
  const bits = w * 8;
  const shift = bits - (signed ? 1 : 0);
  const small = w <= 4;
  const ok = small ? Number.isSafeInteger(v) : typeof v === 'bigint';
  const lim = ok ? (small ? 2 ** shift : w === 8 ? (signed ? SIGN_BIT_64 : U64_LIM) : 1n << BigInt(shift)) : 0;
  req(ok && (v as number) >= (signed ? -(lim as number) : 0) && (v as number) < (lim as number), ok ? 'ArithmeticOverflow' : 'InvalidSchema');
}

function readInt(b: Uint8Array, at: number, w: 1 | 2 | 4 | 8 | 16, signed: boolean, keyOrder: boolean, dv: DataView): number | bigint {
  const le = !keyOrder;
  const flip = keyOrder && signed;
  const bits = w * 8;
  if (w <= 4) {
    let raw = 0;
    for (let i = 0; i < w; i++) raw = (raw << 8) | b[at + (le ? w - 1 - i : i)]!;
    const s = 32 - bits;
    return signed ? ((raw << s) ^ (flip ? 1 << 31 : 0)) >> s : raw >>> 0;
  }
  const off = b.byteOffset + at;
  const w16 = w === 16;
  let hi = dv.getBigUint64(off + (w16 && le ? 8 : 0), le);
  if (flip) hi ^= SIGN_BIT_64;
  const top = signed ? BigInt.asIntN(64, hi) : hi;
  return w16 ? (top << 64n) | dv.getBigUint64(off + (le ? 0 : 8), le) : top;
}

function encodeKeyBytes(ks: AnyKeySchema, key: unknown): Uint8Array {
  if (ks.kind === 'address' || ks.kind === 'raw') return encodeValue(ks, key as never);
  const signed = ks.kind === 'signed';
  checkInt(16, signed, key);
  const out = new Uint8Array(16);
  const dv = new DataView(out.buffer);
  let hi = (key as bigint) >> 64n;
  if (signed) hi ^= SIGN_BIT_64;
  dv.setBigUint64(0, hi, false);
  dv.setBigUint64(8, key as bigint, false);
  return out;
}

interface StructIndex {
  readonly fixedBytes: number;
  readonly varCount: number;
  readonly byName: ReadonlyMap<string, readonly [AnySchema, number, boolean]>;
}

const STRUCT_CACHE = new WeakMap<StructSchema, StructIndex>();

function getStructIndex(schema: StructSchema): StructIndex {
  let cached = STRUCT_CACHE.get(schema);
  if (cached) return cached;
  const byName = new Map<string, readonly [AnySchema, number, boolean]>();
  let fixedBytes = 0;
  let varIdx = 0;
  for (const [name, fs] of Object.entries(schema.fields)) {
    if (fs.fixedWidth !== null) {
      byName.set(name, [fs, fixedBytes, true]);
      fixedBytes += fs.fixedWidth;
    } else {
      byName.set(name, [fs, varIdx++, false]);
    }
  }
  cached = { fixedBytes, varCount: varIdx, byName };
  STRUCT_CACHE.set(schema, cached);
  return cached;
}

const reqDepth = (d: number): number => (req(Number.isSafeInteger(d) && d >= 1 && d <= 16), d);

const reqFixedExt = (len: number, ext: number, absOff: number): void => {
  req(len >= ext, 'Truncated', absOff + 4);
  req(len === ext, 'InvalidBoundary', absOff + ext);
};

function checkIndex(index: number, len: number): void {
  req(Number.isSafeInteger(index) && index >= 0 && index < len, 'IndexOutOfBounds');
}

const readBool = (b: Uint8Array, o: number, absOff: number): boolean => {
  const v = b[o]!;
  req(v <= 1, 'InvalidBool', absOff);
  return v === 1;
};

const reqLen = (len: number, w: number, absOff: number): void =>
  req(len === w, len < w ? 'Truncated' : 'InvalidBoundary', len < w ? absOff : absOff + w);

const truncDir = (len: number, base: number, step: number, absOff: number): number =>
  absOff + len - ((len - base) % step);

const reqSpan = (prev: number, end: number, limit: number, prevOff: number, endOff: number): void => {
  req(prev <= limit, 'InvalidBoundary', prevOff);
  req(end >= prev && end <= limit, 'InvalidBoundary', endOff);
};

const readFloat = (isF64: boolean, bytes: Uint8Array, off: number, absOff: number, dv: DataView): number => {
  const dvOff = bytes.byteOffset + off;
  const v = isF64 ? dv.getFloat64(dvOff, true) : dv.getFloat32(dvOff, true);
  req(
    v === v || (isF64 ? dv.getBigUint64(dvOff, true) === CANONICAL_NAN_F64 : dv.getUint32(dvOff, true) === CANONICAL_NAN_F32),
    'InvalidFloat',
    absOff,
  );
  return v;
};

function readLeafOrView(
  schema: AnySchema,
  bytes: Uint8Array,
  off: number,
  end: number,
  absOff: number,
  dv: DataView,
  depth: number,
): unknown {
  req(depth > 0, 'DepthExceeded');
  const kind = schema.kind;
  if (kind === 'custom') return readLeafOrView(schema.wire, bytes, off, end, absOff, dv, depth);
  const len = end - off;
  const fw = schema.fixedWidth;
  if (isInt(schema) || kind === 'bool' || kind === 'f32' || kind === 'f64' || kind === 'address' || kind === 'raw') {
    reqLen(len, fw!, absOff);
    if (isInt(schema)) return readInt(bytes, off, schema.width, kind === 'signed', false, dv);
    if (kind === 'bool') return readBool(bytes, off, absOff);
    if (kind === 'address') return base58.encode(bytes.subarray(off, end)) as Address;
    if (kind === 'raw') return bytes.subarray(off, end);
    return readFloat(kind === 'f64', bytes, off, absOff, dv);
  }
  const sub = bytes.subarray(off, end);
  if (kind === 'str') {
    try {
      return UTF8_DECODER.decode(sub);
    } catch {
      return decodeAt(schema, sub, absOff, 1);
    }
  }
  if (kind === 'byteList') {
    req(len >= 4, 'Truncated', absOff);
    const count = readU32(sub, 0);
    const ext = checkedExtent(count, 1);
    reqFixedExt(len, ext, absOff);
    req(!count || depth > 1, 'DepthExceeded');
    return sub.subarray(4, ext);
  }
  if (kind === 'struct') return createStructView(schema, sub, absOff, dv, depth);
  if (kind === 'list') return createListView(schema, sub, absOff, dv, depth);
  if (kind === 'map') return createMapView(schema, sub, absOff, dv, depth);
  return decodeAt(schema, sub, absOff, depth);
}

function createStructView<F extends FieldMap>(
  schema: StructSchema<F>,
  bytes: Uint8Array,
  absOff: number,
  dv: DataView,
  depth: number,
): StructView<F> {
  const { fixedBytes, varCount, byName } = getStructIndex(schema);
  req(bytes.length >= fixedBytes, 'Truncated', absOff);
  const payloadStart = varCount ? fixedBytes + (varCount - 1) * 4 : fixedBytes;
  const payloadLen = bytes.length - payloadStart;
  if (!varCount) {
    req(bytes.length === fixedBytes, 'InvalidBoundary', absOff + fixedBytes);
  } else {
    req(bytes.length >= payloadStart, 'Truncated', truncDir(bytes.length, fixedBytes, 4, absOff));
    for (let i = 0, prev = 0; i < varCount - 1; i++) {
      const end = readU32(bytes, fixedBytes + i * 4);
      req(end >= prev && end <= payloadLen, 'InvalidBoundary', absOff + fixedBytes + i * 4);
      prev = end;
    }
  }
  req(!byName.size || depth > 1, 'DepthExceeded');

  const spanOf = (field: string): readonly [AnySchema, number, number] => {
    const entry = byName.get(field);
    req(entry);
    const [fs, loc, isFixed] = entry;
    if (isFixed) return [fs, loc, loc + fs.fixedWidth!];
    const start = loc === 0 ? 0 : readU32(bytes, fixedBytes + (loc - 1) * 4);
    const end = loc === varCount - 1 ? payloadLen : readU32(bytes, fixedBytes + loc * 4);
    reqSpan(start, end, payloadLen, absOff + fixedBytes + (loc - 1) * 4, absOff + fixedBytes + loc * 4);
    return [fs, payloadStart + start, payloadStart + end];
  };

  return {
    bytes,
    get: (field) => {
      const [fs, s, e] = spanOf(field);
      return readLeafOrView(fs, bytes, s, e, absOff + s, dv, depth - 1) as ValueView<F[typeof field]>;
    },
    slice: (field) => {
      const [, s, e] = spanOf(field);
      return bytes.subarray(s, e);
    },
    toObject: () => decodeAt(schema, bytes, absOff, depth) as StructOut<F>,
  };
}

function decodeAt<S extends AnySchema>(schema: S, bytes: Uint8Array, absOff: number, depth: number): Infer<S> {
  try {
    return decodeValue(schema, bytes, { maxDepth: depth });
  } catch (e) {
    if (e instanceof BlubberError && absOff && e.offset !== null) {
      throw new BlubberError(e.kind, e.offset + absOff, e.detail, e.path);
    }
    throw e;
  }
}

const checkedExtent = (len: number, stride: number): number => {
  req(!stride || len <= Math.floor((U32_MAX - 4) / stride), 'ArithmeticOverflow');
  return 4 + len * stride;
};

const TYPED_CTORS = {
  unsigned: { 1: Uint8Array, 2: Uint16Array, 4: Uint32Array, 8: BigUint64Array },
  signed: { 1: Int8Array, 2: Int16Array, 4: Int32Array, 8: BigInt64Array },
  f32: Float32Array,
  f64: Float64Array,
} as const;

function createListView<T extends AnySchema>(
  schema: ListSchema<T>,
  bytes: Uint8Array,
  absOff: number,
  dv: DataView,
  depth: number,
): ListView<T> {
  req(bytes.length >= 4, 'Truncated', absOff);
  const len = readU32(bytes, 0);
  const child = schema.child;
  const ew = child.fixedWidth;
  if (ew !== null) {
    reqFixedExt(bytes.length, checkedExtent(len, ew), absOff);
    req(!len || depth > 1, 'DepthExceeded');
  } else if (!len) {
    req(bytes.length === 4, 'InvalidBoundary', absOff + 4);
  } else {
    req(bytes.length >= checkedExtent(len - 1, 4), 'Truncated', truncDir(bytes.length, 4, 4, absOff));
    req(depth > 1, 'DepthExceeded');
  }
  const payloadStart = ew === null && len > 0 ? 4 + (len - 1) * 4 : 4;
  const payloadLen = bytes.length - payloadStart;

  const elemSpan = (index: number): readonly [number, number] => {
    checkIndex(index, len);
    if (ew !== null) {
      const s = 4 + index * ew;
      return [s, s + ew];
    }
    const prev = index === 0 ? 0 : readU32(bytes, 4 + (index - 1) * 4);
    const end = index === len - 1 ? payloadLen : readU32(bytes, 4 + index * 4);
    reqSpan(prev, end, payloadLen, absOff + 4 + (index - 1) * 4, absOff + 4 + index * 4);
    return [payloadStart + prev, payloadStart + end];
  };

  const get = (index: number): ValueView<T> => {
    const [s, e] = elemSpan(index);
    return readLeafOrView(child, bytes, s, e, absOff + s, dv, depth - 1) as ValueView<T>;
  };

  return {
    bytes,
    len,
    get,
    slice: (index) => {
      const [s, e] = elemSpan(index);
      return bytes.subarray(s, e);
    },
    typedArray: () => {
      const ck = child.kind;
      const ctor =
        ck === 'f32' || ck === 'f64'
          ? TYPED_CTORS[ck]
          : ck === 'unsigned' || ck === 'signed'
            ? (TYPED_CTORS[ck] as Record<number, new (buf: ArrayBufferLike, off: number, len: number) => unknown>)[child.width]
            : undefined;
      req(ctor);
      const bpe = ew!;
      if (ck === 'f32' || ck === 'f64') {
        const isF64 = ck === 'f64';
        for (let i = 0, pos = 4; i < len; i++, pos += bpe) readFloat(isF64, bytes, pos, absOff + pos, dv);
      }
      const byteOff = bytes.byteOffset + 4;
      if (IS_LE && byteOff % bpe === 0) return new ctor(bytes.buffer, byteOff, len) as TypedArrayFor<T>;
      const copy = bytes.slice(4, 4 + len * bpe);
      if (!IS_LE && bpe > 1) {
        for (let i = 0; i < copy.length; i += bpe) copy.subarray(i, i + bpe).reverse();
      }
      return new ctor(copy.buffer, 0, len) as TypedArrayFor<T>;
    },
    toArray: () => decodeAt(schema, bytes, absOff, depth) as readonly Infer<T>[],
    *[Symbol.iterator]() {
      for (let i = 0; i < len; i++) yield get(i);
    },
  };
}

function createMapView<K extends AnyKeySchema, V extends AnySchema>(
  schema: MapSchema<K, V, MapMode>,
  bytes: Uint8Array,
  absOff: number,
  dv: DataView,
  depth: number,
): MapView<K, V> {
  req(bytes.length >= 4, 'Truncated', absOff);
  const len = readU32(bytes, 0);
  const ks = schema.key;
  const kw = ks.fixedWidth;
  const vs = schema.value;
  const vw = vs.fixedWidth;
  const stride = kw + (vw ?? 4);
  const ext = checkedExtent(len, stride);
  if (!len) {
    req(bytes.length === 4, 'InvalidBoundary', absOff + 4);
  } else if (vw !== null) {
    reqFixedExt(bytes.length, ext, absOff);
    req(depth > 1, 'DepthExceeded');
  } else {
    req(bytes.length >= ext, 'Truncated', truncDir(bytes.length, 4, stride, absOff));
    const payloadLen = bytes.length - ext;
    req(readU32(bytes, ext - 4) === payloadLen, 'InvalidBoundary', absOff + ext - 4);
    req(depth > 1, 'DepthExceeded');
  }
  const payloadLen = bytes.length - ext;
  const kKind = ks.kind;
  const kFastScalar = (isInt(ks) && ks.width <= 8) || kKind === 'bool';
  const kSigned = kKind === 'signed';

  const keyAt = (index: number): Infer<K> => {
    checkIndex(index, len);
    const at = 4 + index * stride;
    if (isInt(ks)) return readInt(bytes, at, ks.width, kSigned, true, dv) as Infer<K>;
    if (kKind === 'bool') return readBool(bytes, at, absOff + at) as Infer<K>;
    if (kKind === 'address') return base58.encode(bytes.subarray(at, at + 32)) as Infer<K>;
    return bytes.subarray(at, at + kw) as Infer<K>;
  };

  const valueAt = (index: number): unknown => {
    checkIndex(index, len);
    const at = 4 + index * stride + kw;
    if (vw !== null) return readLeafOrView(vs, bytes, at, at + vw, absOff + at, dv, depth - 1);
    const prev = index === 0 ? 0 : readU32(bytes, at - stride);
    const end = readU32(bytes, at);
    reqSpan(prev, end, payloadLen, absOff + at - stride, absOff + at);
    return readLeafOrView(vs, bytes, ext + prev, ext + end, absOff + ext + prev, dv, depth - 1);
  };

  const findIndex = (key: InferInput<K>): number => {
    let needle: Uint8Array | null = null;
    if (kFastScalar) {
      kKind === 'bool'
        ? req(typeof key === 'boolean', 'InvalidBool')
        : checkInt((ks as UnsignedSchema<number>).width, kSigned, key);
    } else {
      needle = encodeKeyBytes(ks, key);
    }
    for (let lo = 0, hi = len - 1; lo <= hi; ) {
      const mid = (lo + hi) >>> 1;
      const at = 4 + mid * stride;
      let cmp: number;
      if (kFastScalar) {
        const cur =
          kKind === 'bool'
            ? readBool(bytes, at, absOff + at)
            : readInt(bytes, at, (ks as UnsignedSchema<number>).width, kSigned, true, dv);
        cmp = cur === key ? 0 : (cur as number | bigint) < (key as number | bigint) ? -1 : 1;
      } else {
        cmp = cmpBytes(bytes, at, needle!, 0, kw);
      }
      if (cmp === 0) return mid;
      cmp < 0 ? (lo = mid + 1) : (hi = mid - 1);
    }
    return -1;
  };

  const at = (index: number): readonly [Infer<K>, unknown] => [keyAt(index), valueAt(index)];

  function* keys(): IterableIterator<Infer<K>> {
    for (let i = 0; i < len; i++) yield keyAt(i);
  }

  function* entries(): IterableIterator<readonly [Infer<K>, unknown]> {
    for (let i = 0; i < len; i++) yield at(i);
  }

  return {
    bytes,
    len,
    get: (key: InferInput<K>) => {
      const idx = findIndex(key);
      return idx >= 0 ? valueAt(idx) : undefined;
    },
    has: (key: InferInput<K>) => findIndex(key) >= 0,
    keyAt,
    valueAt,
    at,
    first: () => (len > 0 ? at(0) : undefined),
    last: () => (len > 0 ? at(len - 1) : undefined),
    keys,
    entries,
    [Symbol.iterator]: entries,
  } as MapView<K, V>;
}

/**
 * Open a zero-copy lazy view over a standalone Format 1 value (without the 12-byte account header).
 *
 * Unaccessed fields and global `MapView` key order are not scanned up front; returned `bytes`,
 * `slice()`, `typedArray()`, `b.bytes(N)` and `b.byteList()` views alias the caller's `Uint8Array`.
 */
export function viewValue<S extends AnySchema>(
  schema: S,
  input: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): ValueView<S> {
  const bytes = asBytes(input);
  req(bytes.length <= U32_MAX, 'ArithmeticOverflow');
  const depth = reqDepth(opts?.maxDepth ?? 8);
  return readLeafOrView(schema, bytes, 0, bytes.length, 0, new DataView(bytes.buffer), depth) as ValueView<S>;
}

/**
 * Validate the 12-byte Format 1 account header (`discriminator`, `usedLen`) and open a zero-copy
 * lazy `AccountView` over raw bytes without decoding unaccessed fields or map entries.
 *
 * Does not check account owner or `!executable`; verify both yourself or use `viewBlubberAccount`
 * from `blubber-client/kit`. Unaccessed fields and global `MapView` key order stay unvalidated
 * until read, and `bytes`/`slice()`/`typedArray()` views alias the caller's `Uint8Array`.
 */
export function viewAccount<Namespace extends string, F extends FieldMap>(
  schema: AccountSchema<Namespace, F>,
  input: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): AccountView<F> {
  const bytes = asBytes(input);
  req(bytes.length <= U32_MAX, 'ArithmeticOverflow');
  const depth = reqDepth(opts?.maxDepth ?? schema.maxDepth);
  req(bytes.length >= 12, 'Truncated', 0);
  const disc = schema.discriminator;
  req(cmpBytes(bytes, 0, disc, 0, 8) === 0, 'Discriminator', 0);
  const usedLen = readU32(bytes, 8);
  const storageLen = bytes.length;
  req(
    usedLen >= schema.minAccountLen &&
      usedLen <= storageLen &&
      (schema.schema.fixedWidth === null || usedLen === schema.minAccountLen),
    'UsedLength',
    8,
  );
  const body = bytes.subarray(12, usedLen);
  const root = createStructView(schema.schema, body, 12, new DataView(bytes.buffer), depth);
  return {
    ...root,
    usedLen,
    storageLen,
    spareLen: storageLen - usedLen,
  };
}

/** Non-throwing variant of `viewAccount`. */
export function tryViewAccount<Namespace extends string, F extends FieldMap>(
  schema: AccountSchema<Namespace, F>,
  input: ReadonlyUint8Array | Uint8Array,
  opts?: DecodeOptions,
): DecodeResult<AccountView<F>> {
  try {
    return { ok: true, value: viewAccount(schema, input, opts) };
  } catch (error) {
    if (error instanceof BlubberError) return { ok: false, error };
    throw error;
  }
}
