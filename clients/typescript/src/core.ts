import { base58, base64 } from '@scure/base';
import { BlubberError, prependErrorPath, type BlubberErrorKind, type PathSegment } from './errors.js';
import type {
  AccountSchema, AnyKeySchema, AnySchema, EnumSchema, F32Schema, F64Schema, FieldMap,
  Infer, InferInput, ListSchema, ResolvedVariantDef, SignedSchema, StructOut, StructSchema,
  UnsignedSchema,
} from './schema.js';

export const HEADER_LEN = 16;
export const WIRE_VERSION = 2;
export const FLAG_CLOSED = 1;
export const FLAG_CPI_LOCK = 2;
export const MAX_DEPTH = 16;
export const META = Symbol();

const CHUNK_SIZE = 32;
const U32 = 0xffff_ffff;
export const U64 = 0xffff_ffff_ffff_ffffn;
export const U8 = (n: number | ArrayLike<number>): Uint8Array<ArrayBuffer> => new Uint8Array(n as any);
const EMPTY = /* @__PURE__ */ U8(0);
const DEC = /* @__PURE__ */ new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const ENC = /* @__PURE__ */ new TextEncoder();
const LE = /* @__PURE__ */ new Uint8Array(new Uint16Array([1]).buffer)[0] === 1;
const FB = /* @__PURE__ */ new ArrayBuffer(8);
const FD = /* @__PURE__ */ new DataView(FB);
const FU = /* @__PURE__ */ new Uint8Array(FB);
const Q32 = 0x7fc0_0000, Q64 = 0x7ff8_0000_0000_0000n;

export type ReadonlyUint8Array<T extends ArrayBufferLike = ArrayBufferLike> = Omit<Uint8Array<T>, 'copyWithin' | 'fill' | 'reverse' | 'set' | 'sort'> & { readonly [n: number]: number };
export type Address<T extends string = string> = { readonly '__brand:@solana/kit': 'Address' } & ({ readonly '__stringEncoding:@solana/kit': 'base58' } & T);
export type Base58EncodedBytes = { readonly '__stringEncoding:@solana/kit': 'base58' } & string;
export type Base64EncodedBytes = { readonly '__stringEncoding:@solana/kit': 'base64' } & string;
export interface DecodeOptions { readonly maxDepth?: number; }
export interface EncodeOptions { readonly maxDepth?: number; readonly strictKeyOrder?: boolean; }
export interface AccountEncodeOptions extends EncodeOptions { readonly storageLen?: number; readonly editGen?: number; }
export interface FixedPrefixDecodeOptions extends DecodeOptions { readonly storageLen?: number; }
export interface EnvelopeHeader { readonly usedLen: number; readonly flags: number; readonly editGen: number; }
export interface AccountEnvelope<T> { readonly data: T; readonly discriminator: Uint8Array; readonly usedLen: number; readonly storageLen: number; readonly spareLen: number; readonly editGen: number; }
export interface FixedPrefixEnvelope<T> { readonly data: T; readonly discriminator: Uint8Array; readonly usedLen: number; readonly storageLen: number | null; readonly spareLen: number | null; readonly editGen: number; }
export type DecodeResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: BlubberError };

export type TypedArrayFor<T extends AnySchema> =
  T extends UnsignedSchema<number, 1> ? Uint8Array : T extends UnsignedSchema<number, 2> ? Uint16Array :
  T extends UnsignedSchema<number, 4> ? Uint32Array : T extends UnsignedSchema<bigint, 8> ? BigUint64Array :
  T extends SignedSchema<number, 1> ? Int8Array : T extends SignedSchema<number, 2> ? Int16Array :
  T extends SignedSchema<number, 4> ? Int32Array : T extends SignedSchema<bigint, 8> ? BigInt64Array :
  T extends F32Schema ? Float32Array : T extends F64Schema ? Float64Array : never;

export type ValueView<S> =
  S extends { readonly kind: 'struct'; readonly fields: infer F extends FieldMap } ? StructView<F> :
  S extends ListSchema<infer T> ? ListView<T> :
  S extends { readonly kind: 'map'; readonly key: infer K extends AnyKeySchema; readonly value: infer V extends AnySchema } ? MapView<K, V> :
  S extends { readonly kind: 'set'; readonly key: infer K extends AnyKeySchema } ? SetView<K> : Infer<S>;

export interface StructView<F extends FieldMap = FieldMap> {
  readonly bytes: Uint8Array;
  get<K extends keyof F & string>(field: K): ValueView<F[K]>;
  slice<K extends keyof F & string>(field: K): Uint8Array;
  validate(): void;
  toObject(): StructOut<F>;
}
export interface AccountView<F extends FieldMap = FieldMap> extends StructView<F> { readonly usedLen: number; readonly storageLen: number; readonly spareLen: number; readonly editGen: number; }
export interface ListView<T extends AnySchema = AnySchema> extends Iterable<ValueView<T>> {
  readonly bytes: Uint8Array; readonly len: number;
  get(index: number): ValueView<T>; slice(index: number): Uint8Array;
  /** Returns a live TypedArray view over this view's snapshotted buffer (zero-copy when aligned on little-endian hosts). */
  typedArray(): TypedArrayFor<T>;
  validate(): void; toArray(): readonly Infer<T>[];
}
export interface MapView<K extends AnyKeySchema = AnyKeySchema, V extends AnySchema = AnySchema> extends Iterable<readonly [Infer<K>, ValueView<V>]> {
  readonly bytes: Uint8Array; readonly len: number;
  get(key: InferInput<K>): ValueView<V> | undefined; has(key: InferInput<K>): boolean; validate(): void;
  keys(): IterableIterator<Infer<K>>; values(): IterableIterator<ValueView<V>>; entries(): IterableIterator<readonly [Infer<K>, ValueView<V>]>;
  toEntries(): readonly (readonly [Infer<K>, Infer<V>])[];
}
export interface SetView<K extends AnyKeySchema = AnyKeySchema> extends Iterable<Infer<K>> {
  readonly bytes: Uint8Array; readonly len: number;
  has(key: InferInput<K>): boolean; validate(): void; values(): IterableIterator<Infer<K>>; toArray(): readonly Infer<K>[];
}
export type StructMeta = readonly [readonly (readonly [string, AnySchema, number])[], readonly (readonly [string, AnySchema])[], number, ReadonlyMap<string, readonly [AnySchema, number, boolean]>];
export type EnumMeta = readonly [readonly (ResolvedVariantDef | undefined)[], ReadonlyMap<string, ResolvedVariantDef>];

export const hasOwn = Object.hasOwn;
export const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object';
export function fail(k: BlubberErrorKind, o?: number | null, d?: string): never { throw new BlubberError(k, o, d); }
export function req(c: unknown, k: BlubberErrorKind = 'InvalidSchema', o?: number | null, d?: string): asserts c { if (!c) fail(k, o, d); }
export const inRange = (v: number, lo = 0, hi = U32): boolean => Number.isSafeInteger(v) && v >= lo && v <= hi;
export const chk32 = (v: number): number => (req(inRange(v), 'ArithmeticOverflow'), v);
export const checkDepth = (d: number, sd = 0): number => (req(inRange(d, 1, 16) && sd <= 16), d);
export const asBytes = (x: ReadonlyUint8Array | Uint8Array): Uint8Array => (req(x instanceof Uint8Array), new Uint8Array(x.buffer, x.byteOffset, x.byteLength));
export const getMeta = <T>(s: StructSchema | EnumSchema): T => (s as unknown as Record<symbol, T>)[META]!;
const u16 = (b: Uint8Array, o: number): number => b[o]! | (b[o + 1]! << 8);
const w16 = (b: Uint8Array, o: number, v: number): void => { b[o] = v; b[o + 1] = v >>> 8; };
const u32 = (b: Uint8Array, o: number): number => (b[o]! | (b[o + 1]! << 8) | (b[o + 2]! << 16) | (b[o + 3]! << 24)) >>> 0;
const w32 = (b: Uint8Array, o: number, v: number): void => { b[o] = v; b[o + 1] = v >>> 8; b[o + 2] = v >>> 16; b[o + 3] = v >>> 24; };
export const sub = (b: Uint8Array, s: number, e?: number): Uint8Array => b.subarray(s, e);
export const toHex = (b: ReadonlyUint8Array | Uint8Array): string => Array.from(b as Uint8Array, (x) => (256 | x).toString(16).slice(1)).join('');
export const encodeBase58 = base58.encode as (b: Uint8Array) => Base58EncodedBytes;
export const encodeBase64 = base64.encode as (b: Uint8Array) => Base64EncodedBytes;

export function encodeAddress(v: unknown): Uint8Array {
  if (v instanceof Uint8Array) return req(v.length === 32), v;
  if (typeof v === 'string') { try { const d = base58.decode(v); if (d.length === 32) return d; } catch {} }
  fail('InvalidSchema');
}

export function checkIntRange(w: 1 | 2 | 4 | 8 | 16, s: boolean, v: unknown): bigint {
  const ok = w <= 4 ? Number.isSafeInteger(v) : typeof v === 'bigint';
  const lim = ok ? 1n << BigInt(w * 8 - +s) : 0n, big = ok ? BigInt(v as number | bigint) : 0n;
  if (!ok || big < (s ? -lim : 0n) || big >= lim) fail(ok ? 'ArithmeticOverflow' : 'InvalidSchema');
  return big;
}

export function readInt(b: Uint8Array, w: 1 | 2 | 4 | 8 | 16, s: boolean, ko: boolean): number | bigint {
  let v = 0n;
  for (let i = 0; i < w; i++) v = (v << 8n) | BigInt(b[ko ? i : w - 1 - i]!);
  if (ko && s) v ^= 1n << BigInt(w * 8 - 1);
  const out = s ? BigInt.asIntN(w * 8, v) : v;
  return w <= 4 ? Number(out) : out;
}

function decodeUtf8(b: Uint8Array, abs: number): string {
  try { return DEC.decode(b); } catch {
    for (let i = 0, k = 1; i < b.length; i += k) {
      if (b[i]! < 128) { k = 1; continue; }
      for (k = 2; k <= 4; k++) {
        if (i + k <= b.length) try { DEC.decode(sub(b, i, i + k)); break; } catch {}
        if (k === 4) fail('InvalidUtf8', abs + i);
      }
    }
    fail('InvalidUtf8', abs);
  }
}

export const encodeUtf8 = (v: unknown): Uint8Array => (req(typeof v === 'string' && v.isWellFormed(), 'InvalidUtf8'), ENC.encode(v));
const chkZero = (b: Uint8Array, s: number, abs: number): void => { for (let i = s; i < b.length; i++) req(!b[i], 'InvalidPadding', abs + i); };
const reqLen = (a: number, e: number, abs: number, td = 0): void => { req(a >= e, 'Truncated', abs + td); req(a === e, 'InvalidBoundary', abs + e); };
const rdFloat = (f64: boolean, b: Uint8Array, abs: number): number => {
  FU.set(b);
  const v = f64 ? FD.getFloat64(0, true) : FD.getFloat32(0, true);
  return req(v === v || (f64 ? FD.getBigUint64(0, true) === Q64 : FD.getUint32(0, true) === Q32), 'InvalidFloat', abs), v;
};
const cmpLex = (a: Uint8Array, ao: number, al: number, b: Uint8Array, bo: number, bl: number): number => {
  for (let i = 0, n = al < bl ? al : bl; i < n; i++) if (a[ao + i] !== b[bo + i]) return a[ao + i]! < b[bo + i]! ? -1 : 1;
  return al - bl;
};
const cmpU8 = (a: Uint8Array, b: Uint8Array): number => cmpLex(a, 0, a.length, b, 0, b.length);
const bsearch = (n: number, cmp: (i: number) => number): readonly [number, boolean] => {
  let lo = 0, hi = n;
  while (lo < hi) { const m = lo + ((hi - lo) >>> 1), c = cmp(m); if (!c) return [m, true]; if (c < 0) lo = m + 1; else hi = m; }
  return [lo, false];
};
export const discU64 = (b: Uint8Array): bigint => readInt(b, 8, false, false) as bigint;
export const isValidDisc = (d: Uint8Array): boolean => d.length === 8 && discU64(d) !== 0n && discU64(d) !== U64;

/** Validates and parses a 16-byte Blubber account header. */
export function parseEnvelope(b: Uint8Array, disc: Uint8Array, minLen: number, isFixed: boolean, storageLen: number | null = b.length): EnvelopeHeader {
  req(isValidDisc(disc) && minLen >= 16); req(b.length >= 16, 'Truncated', 0);
  const actual = discU64(b);
  req(actual !== U64, 'Closed', 0); req(actual === discU64(disc), 'Discriminator', 0);
  req(b[12] === 2, 'UnsupportedVersion', 12);
  const f = b[13]!;
  req(!(f & ~3), 'InvalidFlags', 13); req(!(f & 1), 'Closed', 13); req(!(f & 2), 'CpiLocked', 13);
  const usedLen = u32(b, 8);
  req(usedLen >= minLen && (storageLen === null || usedLen <= storageLen) && (!isFixed || usedLen === minLen), 'UsedLength', 8);
  return { usedLen, flags: f, editGen: u16(b, 14) };
}

// --- Shared Blubber Directory & Chunked (B = 32) Primitives ---

const valEnds = (b: Uint8Array, s: number, n: number, lim: number, abs: number, w = true): number => {
  let p = 0;
  for (let at = s, st = w ? 4 : 2; n--; at += st) { const e = w ? u32(b, at) : u16(b, at); req(e >= p && e <= lim, 'InvalidBoundary', abs + at); p = e; }
  return p;
};
const elidedAt = (b: Uint8Array, dir: number, i: number, n: number, ps: number, plen: number, abs: number, st = 4): readonly [number, number] => {
  const rd = st === 2 ? u16 : u32, p = i ? rd(b, dir + (i - 1) * st) : 0, e = i === n - 1 ? plen : rd(b, dir + i * st);
  return req(p <= e && e <= plen, 'InvalidBoundary', abs + dir + i * st), [ps + p, ps + e];
};
const structHdr = (b: Uint8Array, fb: number, nv: number, abs: number): number => {
  req(b.length >= fb, 'Truncated', abs);
  if (!nv) return reqLen(b.length, fb, abs), fb;
  const ps = chk32(fb + chk32((nv - 1) * 4));
  return req(b.length >= ps, 'Truncated', abs + b.length - ((b.length - fb) % 4)), ps;
};
const chunkHdr = (b: Uint8Array, count: number, abs: number): readonly [number, number, number] => {
  req(b.length >= 8, 'Truncated', abs + 4);
  const cc = u32(b, 4), cbase = cc * 8;
  req(cc >= 1 && cc <= count && count <= cc * CHUNK_SIZE, 'InvalidBoundary', abs + 4);
  req(cbase <= U32, 'ArithmeticOverflow', abs + 4);
  return req(cbase <= b.length, 'Truncated', abs + 4), [cc, cbase, b.length - cbase];
};
const chunkStep = (b: Uint8Array, c: number, cc: number, count: number, cbase: number, tot: number, abs: number) => {
  const [pC, cum] = elidedAt(b, 8, c, cc, 0, count, abs, 8), [pE, end] = elidedAt(b, 12, c, cc, 0, tot, abs, 8);
  req(cum > pC && (c === cc - 1 || cum < count) && end > pE, 'InvalidBoundary', abs + 8 + c * 8);
  const cs = cbase + pE, cl = end - pE;
  req(cl >= 2, 'InvalidBoundary', abs + cs);
  const h = u16(b, cs), n = h & 0x7fff, w = h > 0x7fff, dir = 2 + (n - 1) * (w ? 4 : 2);
  req(n >= 1 && n <= CHUNK_SIZE && n === cum - pC, 'InvalidBoundary', abs + cs);
  req(dir <= cl, 'Truncated', abs + cs);
  const plen = cl - dir;
  return req(w === (plen > 32767), 'InvalidBoundary', abs + cs), [pC, cs, n, w, cs + dir, plen] as const;
};
const splitMapEntry = (b: Uint8Array, s: number, e: number, kw: number | null, vw: number | null, abs: number): readonly [number, number] => {
  const len = e - s;
  if (kw !== null) return req(len >= kw, 'Truncated', abs + e), [s, s + kw];
  if (vw !== null) return req(len >= vw, 'Truncated', abs + e), [s, e - vw];
  req(len >= 1, 'Truncated', abs + s);
  const b0 = b[s]!, wide = b0 === 0xff, hdr = wide ? 5 : 1;
  let klen = b0;
  if (wide) { req(len >= 5, 'Truncated', abs + e); klen = u32(b, s + 1); req(klen >= 255, 'InvalidBoundary', abs + s); }
  const vs = hdr + klen;
  return req(vs <= len, 'InvalidBoundary', abs + s), [s + hdr, s + vs];
};
const reqAsc = (b: Uint8Array, po: number, pl: number, co: number, cl: number, abs: number): void => {
  const c = cmpLex(b, po, pl, b, co, cl); req(c < 0, c ? 'UnsortedKeys' : 'DuplicateKey', abs + co);
};

function* iterChunkedSpans(b: Uint8Array, count: number, abs: number): Generator<readonly [number, number]> {
  if (!count) { reqLen(b.length, 4, abs); return; }
  const [cc, cbase, tot] = chunkHdr(b, count, abs);
  for (let c = 0; c < cc; c++) {
    const [, cs, n, w, ps, plen] = chunkStep(b, c, cc, count, cbase, tot, abs);
    valEnds(b, cs + 2, n - 1, plen, abs, w);
    for (let i = 0, p = 0; i < n; i++) {
      const e = i === n - 1 ? plen : w ? u32(b, cs + 2 + i * 4) : u16(b, cs + 2 + i * 2);
      yield [ps + p, ps + e];
      p = e;
    }
  }
}

function chunkedBSearch(
  b: Uint8Array, count: number, abs: number, kb: Uint8Array, kw: number | null, vw: number | null, isSet: boolean,
): readonly [number, number] | null {
  if (!count) return reqLen(b.length, 4, abs), null;
  const [cc, cbase, tot] = chunkHdr(b, count, abs);
  let hit: ReturnType<typeof chunkStep> | null = null, ans: readonly [number, number] | null = null;
  const cmpAt = (m: ReturnType<typeof chunkStep>, i: number) => {
    const [s, e] = elidedAt(b, m[1] + 2, i, m[2], m[4], m[5], abs, m[3] ? 4 : 2);
    const [k0, v0] = isSet ? [s, e] : splitMapEntry(b, s, e, kw, vw, abs), c = cmpLex(b, k0, v0 - k0, kb, 0, kb.length);
    if (!c) ans = [isSet ? s : v0, e];
    return c;
  };
  if (bsearch(cc, (mid) => { const m = chunkStep(b, mid, cc, count, cbase, tot, abs), c = cmpAt(m, 0); if (c < 0) hit = m; return c; })[1]) return ans;
  return hit && bsearch(hit[2] - 1, (i) => cmpAt(hit!, i + 1))[1] ? ans : null;
}

function* iterAssoc(
  b: Uint8Array, len: number, ks: AnySchema, vs: AnySchema | null, abs: number, d: number, isSet: boolean,
): Generator<readonly [unknown, number, number]> {
  if (!len) { reqLen(b.length, 4, abs); return; }
  const kw = ks.fixedWidth, vw = vs ? vs.fixedWidth : 0;
  let idx = 0, po = 0, pl = 0;
  if (kw !== null && vw !== null) {
    const st = chk32(kw + vw);
    reqLen(b.length, chk32(4 + chk32(len * st)), abs, 4);
    for (let pos = 4; idx < len; idx++, pos += st) {
      const k = decodeNode(ks, sub(b, pos, pos + kw), abs + pos, d, true);
      if (idx) reqAsc(b, pos - st, kw, pos, kw, abs);
      yield [k, pos + kw, pos + st];
    }
    return;
  }
  for (const [s0, e0] of iterChunkedSpans(b, len, abs)) {
    const [ks0, vs0] = isSet ? [s0, e0] : splitMapEntry(b, s0, e0, kw, vw, abs), kl = vs0 - ks0;
    const k = decodeNode(ks, sub(b, ks0, vs0), abs + ks0, d, true);
    if (idx++) reqAsc(b, po, pl, ks0, kl, abs);
    po = ks0; pl = kl;
    yield [k, vs0, e0];
  }
}

// --- Unified Blubber Decoder ---

export function decodeFixedFields(ff: readonly (readonly [string, AnySchema, number])[], b: Uint8Array, base: number, abs: number, d: number): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  let seg = '';
  try { for (const [n, fs, rel] of ff) { seg = n; out[n] = decodeNode(fs, sub(b, base + rel, base + rel + fs.fixedWidth!), abs + rel, d); } }
  catch (e) { prependErrorPath(e, seg); }
  return out;
}

function decodeChunkedStrings(b: Uint8Array, count: number, abs: number, d: number, sorted: boolean): string[] {
  req(d > 0, 'DepthExceeded');
  const [cc, cbase, tot] = chunkHdr(b, count, abs), out: string[] = [];
  let po = 0, pl = 0;
  try {
    for (let c = 0; c < cc; c++) {
      const [, cs, n, w, ps, plen] = chunkStep(b, c, cc, count, cbase, tot, abs);
      valEnds(b, cs + 2, n - 1, plen, abs, w);
      const pay = sub(b, ps, ps + plen);
      let whole: string | undefined;
      try { whole = DEC.decode(pay); } catch {}
      for (let i = 0, p = 0, asc = whole?.length === plen; i < n; i++) {
        const e = i === n - 1 ? plen : w ? u32(b, cs + 2 + i * 4) : u16(b, cs + 2 + i * 2);
        if (whole && i < n - 1 && e > 0 && e < plen) req((pay[e]! & 0xc0) !== 0x80, 'InvalidUtf8', abs + ps + e);
        const s = asc ? whole!.slice(p, e) : decodeUtf8(sub(pay, p, e), abs + ps + p);
        if (sorted && out.length) reqAsc(b, po, pl, ps + p, e - p, abs);
        po = ps + p; pl = e - p;
        out.push(s);
        p = e;
      }
    }
  } catch (e) { prependErrorPath(e, out.length); }
  return out;
}

export function decodeNode(s: AnySchema, b: Uint8Array, abs: number, depth: number, ko = false): unknown {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, fw = s.fixedWidth, d = depth - 1, len = b.length;
  const at = (fs: AnySchema, x: number, y: number, dd = d, k = false) => decodeNode(fs, sub(b, x, y), abs + x, dd, k);
  if (t <= 2) return reqLen(len, a.width, abs), readInt(b, a.width, t === 2, ko);
  if (t === 3) return reqLen(len, 1, abs), req(b[0]! <= 1, 'InvalidBool', abs), b[0] === 1;
  if (t === 4) return reqLen(len, 32, abs), encodeBase58(b);
  if (t === 5) return decodeUtf8(b, abs);
  if (t === 13 || t === 14) return reqLen(len, fw!, abs), rdFloat(t === 14, b, abs);
  if (t === 10) return decodeNode(a.repr, b, abs, d, ko);
  if (t === 12) {
    const ew = a.elem.fixedWidth as number, out: unknown[] = [];
    reqLen(len, fw!, abs);
    try { for (let i = 0; i < a.len; i++) out.push(at(a.elem, i * ew, (i + 1) * ew, d, ko)); }
    catch (e) { prependErrorPath(e, out.length); }
    return out;
  }
  if (t === 6) {
    if (fw !== null) reqLen(len, fw, abs); else req(len >= 1, 'Truncated', abs);
    if (!b[0]) return fw !== null ? chkZero(b, 1, abs) : req(len === 1, 'InvalidBoundary', abs + 1), a.tagged ? { __option: 'None' } : null;
    req(b[0] === 1, 'InvalidTag', abs);
    const v = at(a.child, 1, len);
    return a.tagged ? { __option: 'Some', value: v } : v;
  }
  if (t === 7) {
    req(len >= 4, 'Truncated', abs);
    const count = u32(b, 0), elem = a.elem as AnySchema, ew = elem.fixedWidth;
    if (!count) return reqLen(len, 4, abs), [];
    if (ew === null && (elem as any).t === 5) return decodeChunkedStrings(b, count, abs, d, false);
    if (ew !== null) { reqLen(len, chk32(4 + chk32(count * ew)), abs, 4); req(d > 0, 'DepthExceeded'); }
    const out: unknown[] = [];
    try {
      if (ew !== null) for (let i = 0; i < count; i++) out.push(at(elem, 4 + i * ew, 4 + (i + 1) * ew));
      else for (const [s0, e0] of iterChunkedSpans(b, count, abs)) out.push(at(elem, s0, e0));
    } catch (e) { prependErrorPath(e, out.length); }
    return out;
  }
  if (t === 8 || t === 15) {
    req(len >= 4, 'Truncated', abs);
    const isSet = t === 15, count = u32(b, 0), ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema);
    const wrap = (o: unknown[]) => a.as === 'set' ? new Set(o) : a.as === 'map' ? new Map(o as [unknown, unknown][]) : o;
    if (!count) return reqLen(len, 4, abs), wrap([]);
    if (isSet && ks.fixedWidth === null) return wrap(decodeChunkedStrings(b, count, abs, d, true));
    const out: unknown[] = [];
    try {
      for (const [k, v0, v1] of iterAssoc(b, count, ks, vs, abs, d, isSet)) out.push(isSet ? k : [k, at(vs!, v0, v1)]);
    } catch (e) { prependErrorPath(e, out.length); }
    return wrap(out);
  }
  if (t === 9) {
    const [ff, vf, fb] = getMeta<StructMeta>(s as StructSchema), nv = vf.length, ps = structHdr(b, fb, nv, abs);
    if (!nv) return decodeFixedFields(ff, b, 0, abs, d);
    const plen = len - ps; valEnds(b, fb, nv - 1, plen, abs);
    const out = decodeFixedFields(ff, b, 0, abs, d);
    let seg = '';
    try { for (let i = 0, p = 0; i < nv; i++) { const [n, fs] = vf[i]!, e = i === nv - 1 ? plen : u32(b, fb + i * 4); seg = n; out[n] = at(fs, ps + p, ps + e); p = e; } }
    catch (e) { prependErrorPath(e, seg); }
    return out;
  }
  if (fw !== null) reqLen(len, fw, abs); else req(len >= 1, 'Truncated', abs);
  const v = getMeta<EnumMeta>(s as EnumSchema)[0][b[0]!]; req(v, 'InvalidTag', abs);
  if (!v.payload) return fw !== null ? chkZero(b, 1, abs) : req(len === 1, 'InvalidBoundary', abs + 1), { __kind: v.name };
  const pEnd = fw !== null ? 1 + v.payload.fixedWidth! : len;
  if (fw !== null) chkZero(b, pEnd, abs);
  let val: unknown;
  try { val = at(v.payload, 1, pEnd); } catch (e) { prependErrorPath(e, v.key); }
  return v.key !== undefined ? { __kind: v.name, [v.key]: val } : { __kind: v.name, ...(val as Record<string, unknown>) };
}

// --- Compact Single-Pass Blubber Encoder ---

const concat = (parts: Uint8Array[], head = 0): Uint8Array<ArrayBuffer> => {
  let tot = head;
  for (const p of parts) tot = chk32(tot + p.length);
  const out = U8(tot);
  for (const p of parts) { out.set(p, head); head += p.length; }
  return out;
};
const elidedPack = (parts: Uint8Array[], dirOff: number, w = true): Uint8Array<ArrayBuffer> => {
  const n = parts.length, out = concat(parts, n ? chk32(dirOff + chk32((n - 1) * (w ? 4 : 2))) : dirOff);
  for (let i = 0, c = 0; i < n - 1; i++) { c += parts[i]!.length; w ? w32(out, dirOff + i * 4, c) : w16(out, dirOff + i * 2, c); }
  return out;
};
const tagged = (tag: number, pay?: Uint8Array, fw?: number | null): Uint8Array<ArrayBuffer> => {
  const o = U8(fw ?? (pay ? chk32(1 + pay.length) : 1));
  return o[0] = tag, pay && o.set(pay, 1), o;
};
function packChunks(parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const n = parts.length;
  if (!n) return U8(4);
  const cc = Math.ceil(n / CHUNK_SIZE), chunks: Uint8Array[] = [];
  for (let base = 0; base < n; base += CHUNK_SIZE) {
    const sl = parts.slice(base, base + CHUNK_SIZE);
    let plen = 0; for (const p of sl) plen = chk32(plen + p.length);
    const w = plen > 32767, ch = elidedPack(sl, 2, w);
    w16(ch, 0, sl.length | (w ? 0x8000 : 0)); chunks.push(ch);
  }
  const out = concat(chunks, chk32(cc * 8));
  w32(out, 0, n); w32(out, 4, cc);
  for (let c = 0, rel = 0; c < cc - 1; c++) { rel += chunks[c]!.length; w32(out, 8 + c * 8, (c + 1) * CHUNK_SIZE); w32(out, 12 + c * 8, rel); }
  return out;
}

export function enc(s: AnySchema, val: unknown, depth: number, strict: boolean, ko = false): Uint8Array<ArrayBuffer> {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, fw = s.fixedWidth, d = depth - 1;
  if (t === 10) return enc(a.repr, val, d, strict, ko);
  if (t <= 2) {
    const w = a.width as 1 | 2 | 4 | 8 | 16;
    let u = checkIntRange(w, t === 2, val);
    if (ko && t === 2) u ^= 1n << BigInt(w * 8 - 1);
    const o = U8(w);
    for (let i = 0; i < w; i++, u >>= 8n) o[ko ? w - 1 - i : i] = Number(u & 255n);
    return o;
  }
  if (t === 3) return req(typeof val === 'boolean', 'InvalidBool'), U8([+val]);
  if (t === 4) return encodeAddress(val).slice();
  if (t === 5) return encodeUtf8(val).slice();
  if (t === 13 || t === 14) {
    req(typeof val === 'number', 'InvalidFloat');
    if (val !== val) t === 14 ? FD.setBigUint64(0, Q64, true) : FD.setUint32(0, Q32, true);
    else t === 14 ? FD.setFloat64(0, val, true) : FD.setFloat32(0, val, true);
    return FU.slice(0, fw!);
  }
  if (t === 12) {
    req((Array.isArray(val) || (a.elem.t === 1 && a.elem.width === 1 && val instanceof Uint8Array)) && (val as ArrayLike<unknown>).length === a.len, 'InvalidBoundary');
    const arr = val as ArrayLike<unknown>, ew = a.elem.fixedWidth as number, out = U8(fw!);
    let i = 0;
    try { for (; i < a.len; i++) out.set(enc(a.elem, arr[i], d, strict, ko), i * ew); }
    catch (e) { prependErrorPath(e, i); }
    return out;
  }
  if (t === 6) {
    const tg = a.tagged as boolean;
    const has = tg ? (req(isObj(val) && hasOwn(val, '__option') && (val.__option === 'None' || val.__option === 'Some'), 'InvalidTag'), val.__option === 'Some') : (req(val !== undefined), val !== null);
    if (!has) return U8(fw ?? 1);
    try { return tagged(1, enc(a.child, tg ? (req(hasOwn(val as any, 'value')), (val as any).value) : val, d, strict)); } catch (e) { prependErrorPath(e, tg ? 'value' : undefined); }
  }
  if (t === 7) {
    const elem = a.elem as AnySchema;
    const items = Array.isArray(val) ? val : (elem as any).t === 1 && (elem as any).width === 1 && val instanceof Uint8Array ? val : fail('InvalidSchema');
    const n = chk32(items.length);
    if (!n) return U8(4);
    const parts: Uint8Array[] = [];
    try { for (let i = 0; i < n; i++) parts.push(enc(elem, items[i], d, strict)); }
    catch (e) { prependErrorPath(e, parts.length); }
    if (elem.fixedWidth !== null) { const out = concat(parts, 4); return w32(out, 0, n), out; }
    return packChunks(parts);
  }
  if (t === 8 || t === 15) {
    req(isObj(val) && Symbol.iterator in val);
    const isSet = t === 15, ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema);
    const kw = ks.fixedWidth, vw = vs ? vs.fixedWidth : 0, raw: [Uint8Array, Uint8Array][] = [];
    try {
      for (const item of val as Iterable<unknown>) {
        const kb = enc(ks, isSet ? item : (req(Array.isArray(item) && item.length >= 2), item[0]), d, false, true);
        raw.push([kb, isSet ? EMPTY : enc(vs!, (item as unknown[])[1], d, strict)]);
      }
    } catch (e) { prependErrorPath(e, raw.length); }
    const n = chk32(raw.length);
    if (!n) return U8(4);
    if (!strict) raw.sort((x, y) => cmpU8(x[0], y[0]));
    for (let i = 1; i < n; i++) { const c = cmpU8(raw[i - 1]![0], raw[i]![0]); req(c < 0, strict && c > 0 ? 'UnsortedKeys' : 'DuplicateKey'); }
    if (kw !== null && vw !== null) {
      const st = chk32(kw + vw), out = U8(chk32(4 + chk32(n * st))); w32(out, 0, n);
      for (let i = 0, p = 4; i < n; i++, p += st) { out.set(raw[i]![0], p); if (!isSet) out.set(raw[i]![1], p + kw); }
      return out;
    }
    return packChunks(raw.map(([kb, vb]) => {
      if (isSet) return kb;
      const hdr = kw === null && vw === null ? (kb.length <= 254 ? 1 : 5) : 0;
      const o = U8(chk32(chk32(hdr + kb.length) + vb.length));
      if (hdr === 1) o[0] = kb.length; else if (hdr === 5) { o[0] = 0xff; w32(o, 1, kb.length); }
      return o.set(kb, hdr), o.set(vb, hdr + kb.length), o;
    }));
  }
  if (t === 9) {
    req(isObj(val) && !Array.isArray(val));
    const [ff, vf, fb] = getMeta<StructMeta>(s as StructSchema), vps: Uint8Array[] = [];
    let seg = '';
    try {
      for (const [n, fs] of vf) { seg = n; req(hasOwn(val, n)); vps.push(enc(fs, val[n], d, strict)); }
      const out = elidedPack(vps, fb);
      for (const [n, fs, rel] of ff) { seg = n; req(hasOwn(val, n)); out.set(enc(fs, val[n], d, strict), rel); }
      return out;
    } catch (e) { prependErrorPath(e, seg); }
  }
  req(isObj(val) && hasOwn(val, '__kind') && typeof val.__kind === 'string', 'InvalidTag');
  const v = getMeta<EnumMeta>(s as EnumSchema)[1].get(val.__kind); req(v, 'InvalidTag');
  if (!v.payload) return tagged(v.tag, undefined, fw);
  try { return tagged(v.tag, enc(v.payload, v.key !== undefined ? (req(hasOwn(val, v.key)), val[v.key]) : val, d, strict), fw); }
  catch (e) { prependErrorPath(e, v.key); }
}

/** Decode any standalone Blubber value schema from `bytes`. */
export const decodeValue = <S extends AnySchema>(s: S, bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): Infer<S> => {
  const b = asBytes(bytes).slice(); chk32(b.length);
  return decodeNode(s, b, 0, checkDepth(opts?.maxDepth ?? 16, s.depth)) as Infer<S>;
};
/** Encode any standalone Blubber value schema into a fresh `Uint8Array`. */
export const encodeValue = <S extends AnySchema>(s: S, val: InferInput<S>, opts?: EncodeOptions): Uint8Array<ArrayBuffer> =>
  enc(s, val, checkDepth(opts?.maxDepth ?? 16, s.depth), !!opts?.strictKeyOrder);

export function encodeAccountFrame<F extends FieldMap>(acct: AccountSchema<string, F>, value: unknown, opts?: AccountEncodeOptions): Uint8Array<ArrayBuffer> {
  const eg = opts?.editGen ?? 0; req(inRange(eg, 0, 0xffff), 'ArithmeticOverflow');
  const pay = enc(acct.schema, value, checkDepth(opts?.maxDepth ?? acct.maxDepth, acct.schema.depth), !!opts?.strictKeyOrder);
  const used = chk32(16 + pay.length), stor = chk32(opts?.storageLen ?? used);
  req(stor >= used, 'Capacity');
  const f = U8(stor);
  f.set(acct.discriminator, 0); w32(f, 8, used); f[12] = 2; w16(f, 14, eg); f.set(pay, 16);
  return f;
}

/** Atomically encode a Blubber account into `target` at `offset` (zero partial writes on error). */
export function encodeAccountInto<F extends FieldMap>(acct: AccountSchema<string, F>, value: InferInput<AccountSchema<string, F>>, target: Uint8Array, offset = 0, opts?: AccountEncodeOptions): number {
  const f = encodeAccountFrame(acct, value, opts);
  req(inRange(offset, 0, target.length) && offset + f.length <= target.length, 'Capacity', offset);
  return target.set(f, offset), offset + f.length;
}

// --- Unified View Engine (Lazy-by-Default `viewAccount` + Full-Scan `viewAccountVerified`) ---

function viewNode(s: AnySchema, b: Uint8Array, abs: number, depth: number): unknown {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, dec = () => decodeNode(s, b, abs, depth), val = () => { dec(); };
  const subV = (fs: AnySchema, x: number, y: number, seg?: PathSegment) => {
    try { return viewNode(fs, sub(b, x, y), abs + x, depth - 1); } catch (e) { prependErrorPath(e, seg); }
  };
  if (t === 9) {
    const [, vf, fb, byName] = getMeta<StructMeta>(s as StructSchema), nv = vf.length, ps = structHdr(b, fb, nv, abs);
    const fspan = (f: string): readonly [AnySchema, number, number] => {
      const h = byName.get(f); req(h);
      return h[2] ? [h[0], h[1], h[1] + h[0].fixedWidth!] : [h[0], ...elidedAt(b, fb, h[1], nv, ps, b.length - ps, abs)];
    };
    return {
      bytes: b, validate: val, toObject: dec,
      slice: (f: string) => { const [, x, y] = fspan(f); return sub(b, x, y); },
      get: (f: string) => { const [fs, x, y] = fspan(f); return subV(fs, x, y, f); },
    };
  }
  if (t === 7) {
    req(b.length >= 4, 'Truncated', abs);
    const len = u32(b, 0), elem = a.elem as AnySchema, ew = elem.fixedWidth;
    if (ew !== null) reqLen(b.length, chk32(4 + chk32(len * ew)), abs, 4); else if (!len) reqLen(b.length, 4, abs);
    const span = (i: number): readonly [number, number] => {
      req(inRange(i, 0, len - 1), 'IndexOutOfBounds');
      if (ew !== null) return [4 + i * ew, 4 + (i + 1) * ew];
      const [cc, cbase, tot] = chunkHdr(b, len, abs), [lo] = bsearch(cc - 1, (m) => (u32(b, 8 + m * 8) <= i ? -1 : 1));
      const [pC, cs, n, w, ps, plen] = chunkStep(b, lo, cc, len, cbase, tot, abs);
      return elidedAt(b, cs + 2, i - pC, n, ps, plen, abs, w ? 4 : 2);
    };
    const v = {
      bytes: b, len, validate: val, toArray: dec,
      slice: (i: number) => { const [x, y] = span(i); return sub(b, x, y); },
      get: (i: number) => { const [x, y] = span(i); return subV(elem, x, y, i); },
      typedArray: () => {
        const et = (elem as any).t as number;
        const C = ew && ((et <= 2 && ew <= 8) || et >= 13) && (globalThis as any)[`${ew === 8 && et <= 2 ? 'Big' : ''}${et === 1 ? 'Uint' : et === 2 ? 'Int' : 'Float'}${ew * 8}Array`];
        req(C);
        if (et >= 13) dec();
        const raw = sub(b, 4, 4 + len * ew), ok = LE && !(raw.byteOffset % ew);
        return new C(ok ? raw.buffer : raw.slice().buffer, ok ? raw.byteOffset : 0, len);
      },
      *[Symbol.iterator]() { for (let i = 0; i < len; i++) yield v.get(i); },
    };
    return v;
  }
  if (t === 8 || t === 15) {
    req(b.length >= 4, 'Truncated', abs);
    const isSet = t === 15, len = u32(b, 0), ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema);
    const kw = ks.fixedWidth, vw = vs ? vs.fixedWidth : 0, flat = kw !== null && vw !== null;
    if (!len) reqLen(b.length, 4, abs);
    else if (flat) reqLen(b.length, chk32(4 + chk32(len * chk32(kw + vw))), abs, 4);
    const find = (k: unknown): readonly [number, number] | null => {
      const kb = enc(ks, k, depth - 1, false, true);
      if (!len) return null;
      if (flat) {
        const st = kw + vw, [mid, ok] = bsearch(len, (i) => cmpLex(b, 4 + i * st, kw, kb, 0, kw));
        return ok ? [4 + mid * st + kw, 4 + mid * st + st] : null;
      }
      return chunkedBSearch(b, len, abs, kb, kw, vw, isSet);
    };
    const valAt = (v0: number, v1: number) => subV(vs!, v0, v1);
    function* iter(mode: 0 | 1 | 2) {
      for (const [k, v0, v1] of iterAssoc(b, len, ks, vs, abs, depth - 1, isSet))
        yield mode === 0 ? k : mode === 1 ? valAt(v0, v1) : [k, valAt(v0, v1)] as const;
    }
    const keys = () => iter(0), arr = () => { const d: any = dec(); return Array.isArray(d) ? d : [...d]; };
    const base = { bytes: b, len, validate: val, has: (k: unknown) => find(k) !== null };
    if (isSet) return Object.assign(base, { values: keys, [Symbol.iterator]: keys, toArray: arr });
    const entries = () => iter(2);
    return Object.assign(base, {
      get: (k: unknown) => { const sp = find(k); return sp ? valAt(sp[0], sp[1]) : undefined; },
      keys, values: () => iter(1), entries, [Symbol.iterator]: entries, toEntries: arr,
    });
  }
  return dec();
}

const openV = (s: AnySchema, input: ReadonlyUint8Array | Uint8Array, verified: boolean, o?: DecodeOptions, acct?: AccountSchema<any, any>): any => {
  const b = asBytes(input).slice(), d = checkDepth(o?.maxDepth ?? acct?.maxDepth ?? 16, s.depth); chk32(b.length);
  const h = acct && parseEnvelope(b, acct.discriminator, acct.minAccountLen, s.fixedWidth !== null, b.length);
  const pay = h ? sub(b, 16, h.usedLen) : b, off = h ? 16 : 0;
  if (verified) decodeNode(s, pay, off, d);
  const v = viewNode(s, pay, off, d);
  return h ? { ...(v as object), usedLen: h.usedLen, storageLen: b.length, spareLen: b.length - h.usedLen, editGen: h.editGen } : v;
};

/** Open a lazy view over a standalone Blubber value (validates on demand; call `.validate()` for full scan). */
export const viewValue = <S extends AnySchema>(s: S, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): ValueView<S> => openV(s, b, false, o);
/** Open a full-scan verified view over a standalone Blubber value (validates all bytes upfront). */
export const viewValueVerified = <S extends AnySchema>(s: S, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): ValueView<S> => openV(s, b, true, o);
/** Open a lazy view over a Blubber account (snapshots bytes, validates 16 B envelope; call `.validate()` for full scan). */
export const viewAccount = <F extends FieldMap>(a: AccountSchema<string, F>, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): AccountView<F> => openV(a.schema, b, false, o, a);
/** Open a full-scan verified view over a Blubber account (snapshots bytes, validates 16 B envelope + every used byte upfront). */
export const viewAccountVerified = <F extends FieldMap>(a: AccountSchema<string, F>, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): AccountView<F> => openV(a.schema, b, true, o, a);

/** Binary-search a sorted decoded map entry array in `O(log n)` time using canonical wire key order. */
export function mapGet<K extends AnyKeySchema, V>(entries: readonly (readonly [Infer<K>, V])[], key: InferInput<K>, ks: K): V | undefined {
  const t = enc(ks, key, 16, false, true), [i, ok] = bsearch(entries.length, (m) => cmpU8(enc(ks, entries[m]![0], 16, false, true), t));
  return ok ? entries[i]![1] : undefined;
}
/** Check whether `key` exists in a sorted decoded map entry array in `O(log n)` time. */
export const mapHas = <K extends AnyKeySchema, V>(entries: readonly (readonly [Infer<K>, V])[], key: InferInput<K>, ks: K): boolean => mapGet(entries, key, ks) !== undefined;
