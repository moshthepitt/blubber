import { base58, base64 } from '@scure/base';
import { BlubberError, prependErrorPath, type BlubberErrorKind, type PathSegment } from './errors.js';
import type {
  AccountSchema, AnyKeySchema, AnySchema, ChunkedListSchema, EnumSchema, F32Schema, F64Schema,
  FieldMap, FlatListSchema, FlatMapSchema, FlatSetSchema, Infer, InferInput, PagedMapSchema, PagedSetSchema,
  ResolvedVariantDef, SignedSchema, StructOut, StructSchema, TaggedOption, UnsignedSchema,
} from './schema.js';

export const HEADER_LEN = 16;
export const WIRE_VERSION = 2;
export const FLAG_CLOSED = 1;
export const FLAG_CPI_LOCK = 2;
export const MAX_DEPTH = 16;
export const META = Symbol();

const U32 = 0xffff_ffff;
const U64 = 0xffff_ffff_ffff_ffffn;
export const U8 = (n: number | ArrayLike<number>): Uint8Array<ArrayBuffer> => new Uint8Array(n as any);
const EMPTY = /* @__PURE__ */ U8(0);
const DEC = /* @__PURE__ */ new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const ENC = /* @__PURE__ */ new TextEncoder();
const LE = /* @__PURE__ */ new Uint8Array(new Uint16Array([1]).buffer)[0] === 1;
const FB = /* @__PURE__ */ new ArrayBuffer(8);
const FD = /* @__PURE__ */ new DataView(FB);
const FU = /* @__PURE__ */ new Uint8Array(FB);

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
  S extends FlatListSchema<infer T> | ChunkedListSchema<infer T> ? ListView<T> :
  S extends { readonly kind: 'flatMap' | 'pagedMap'; readonly key: infer K extends AnyKeySchema; readonly value: infer V extends AnySchema } ? MapView<K, V> :
  S extends { readonly kind: 'flatSet' | 'pagedSet'; readonly key: infer K extends AnyKeySchema } ? SetView<K> : Infer<S>;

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
  get(index: number): ValueView<T>; slice(index: number): Uint8Array; typedArray(): TypedArrayFor<T>;
  validate(): void; toArray(): readonly Infer<T>[];
}
export interface MapView<K extends AnyKeySchema = AnyKeySchema, V extends AnySchema = AnySchema> extends Iterable<readonly [Infer<K>, ValueView<V>]> {
  readonly bytes: Uint8Array; readonly len: number;
  get(key: InferInput<K>): ValueView<V> | undefined; has(key: InferInput<K>): boolean; validate(): void;
  keys(): IterableIterator<Infer<K>>; entries(): IterableIterator<readonly [Infer<K>, ValueView<V>]>;
  toEntries(): readonly (readonly [Infer<K>, Infer<V>])[];
}
export interface SetView<K extends AnyKeySchema = AnyKeySchema> extends Iterable<Infer<K>> {
  readonly bytes: Uint8Array; readonly len: number;
  has(key: InferInput<K>): boolean; validate(): void; values(): IterableIterator<Infer<K>>; toArray(): readonly Infer<K>[];
}
export type StructMeta = readonly [readonly (readonly [string, AnySchema, number])[], readonly (readonly [string, AnySchema])[], number, ReadonlyMap<string, readonly [AnySchema, number, boolean]>];
export type EnumMeta = readonly [readonly (ResolvedVariantDef | undefined)[], ReadonlyMap<string, ResolvedVariantDef>];

export const hasOwn = Object.hasOwn;
export const isObj = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object';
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

export function readInt(b: Uint8Array, at: number, w: 1 | 2 | 4 | 8 | 16, s: boolean, ko: boolean): number | bigint {
  let v = 0n;
  for (let i = 0; i < w; i++) v = (v << 8n) | BigInt(b[at + (ko ? i : w - 1 - i)]!);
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
const chkZero = (b: Uint8Array, s: number, e: number, abs: number): void => { for (let i = s; i < e; i++) req(!b[i], 'InvalidPadding', abs + i); };
const reqLen = (a: number, e: number, abs: number, td = 0): void => { req(a >= e, 'Truncated', abs + td); req(a === e, 'InvalidBoundary', abs + e); };
const rdFloat = (f64: boolean, b: Uint8Array, o: number, abs: number): number => {
  FU.set(sub(b, o, o + (f64 ? 8 : 4)));
  const v = f64 ? FD.getFloat64(0, true) : FD.getFloat32(0, true);
  return req(v === v || (f64 ? FD.getBigUint64(0, true) === 0x7ff8_0000_0000_0000n : FD.getUint32(0, true) === 0x7fc0_0000), 'InvalidFloat', abs), v;
};
const cmpLex = (a: Uint8Array, ao: number, al: number, b: Uint8Array, bo: number, bl: number): number => {
  for (let i = 0, n = al < bl ? al : bl; i < n; i++) if (a[ao + i] !== b[bo + i]) return a[ao + i]! < b[bo + i]! ? -1 : 1;
  return al - bl;
};
const cmpU8 = (a: Uint8Array, b: Uint8Array): number => cmpLex(a, 0, a.length, b, 0, b.length);
const bsearch = (n: number, cmp: (i: number) => number): readonly [number, boolean] => {
  let lo = 0, hi = n;
  while (lo < hi) { const m = (lo + hi) >>> 1, c = cmp(m); if (!c) return [m, true]; if (c < 0) lo = m + 1; else hi = m; }
  return [lo, false];
};
export const discU64 = (b: Uint8Array): bigint => readInt(b, 0, 8, false, false) as bigint;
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

// --- Shared Blubber Directory, ChunkedList, and PagedMap Primitives ---

const valEnds = (b: Uint8Array, s: number, n: number, st: number, lim: number, abs: number, w = true): number => {
  let p = 0;
  for (let at = s; n--; at += st) { const e = w ? u32(b, at) : u16(b, at); req(e >= p && e <= lim, 'InvalidBoundary', abs + at); p = e; }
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
const chunkHdr = (b: Uint8Array, abs: number): readonly [number, number, number] => {
  req(b.length >= 8, 'Truncated', abs + 4);
  const cc = u32(b, 4), cbase = (req(cc >= 1, 'InvalidBoundary', abs + 4), chk32(8 + chk32((cc - 1) * 8)));
  return req(cbase <= b.length, 'Truncated', abs + 4), [cc, cbase, b.length - cbase];
};
const chunkStep = (b: Uint8Array, c: number, cc: number, count: number, cbase: number, tot: number, B: number, abs: number) => {
  const [pC, cum] = elidedAt(b, 8, c, cc, 0, count, abs, 8), [pE, end] = elidedAt(b, 12, c, cc, 0, tot, abs, 8);
  req(cum > pC && (c === cc - 1 || cum < count) && end > pE, 'InvalidBoundary', abs + 8 + c * 8);
  const cs = cbase + pE, cl = end - pE;
  req(cl >= 2, 'InvalidBoundary', abs + cs);
  const h = u16(b, cs), n = h & 0x7fff, w = h > 0x7fff, dir = 2 + (n - 1) * (w ? 4 : 2);
  req(n >= 1 && n <= B && n === cum - pC, 'InvalidBoundary', abs + cs);
  req(dir <= cl, 'Truncated', abs + cs);
  const plen = cl - dir;
  return req(w === (plen > 32767), 'InvalidBoundary', abs + cs), [pC, cs, n, w, cs + dir, plen] as const;
};
const flatLayout = (ks: AnySchema, vs: AnySchema | null, n: number) => {
  const kw = ks.fixedWidth!, vw = vs ? vs.fixedWidth : 0, st = chk32(kw + (vw ?? 4));
  return [kw, vw, st, chk32(4 + chk32(n * st))] as const;
};
const pagedHdr = (b: Uint8Array, P: number, abs: number): readonly [number, number, number, number] => {
  req(b.length >= 16, 'Truncated', abs); req(!b[1], 'InvalidFlags', abs + 1);
  const h = b[0]!; req(h >= 1 && h <= 4, 'DepthExceeded', abs); req(u16(b, 2) === P, 'InvalidBoundary', abs + 2);
  const cnt = u32(b, 4), pc = u32(b, 8), root = u32(b, 12);
  return req(pc >= 1 && root < pc && chk32(16 + chk32(pc * P)) === b.length, 'InvalidBoundary', abs + 8), [h, cnt, pc, root];
};

type KB = readonly [number, number] | null;

function pagedExec(
  ks: AnySchema, P: number, b: Uint8Array, abs: number, kb: Uint8Array | null,
  onLeaf?: (k: unknown, off: number, kl: number, vl: number) => void,
): readonly [number, number] | null {
  req(!b[1], 'InvalidFlags', abs + 1);
  const cmpB = (o1: number, l1: number, o2: number, l2: number) => cmpLex(b, o1, l1, b, o2, l2);
  let pc = 0;
  const scan = (pb: number, mode: 0 | 1 | 2, lvl: number, lo: KB, hi: KB): readonly [number, number] => {
    const leaf = mode !== 1, hdr = [4, 8, 12][mode]!, sw = leaf ? 6 : 8, n = u16(b, pb + 2), loB = hdr + n * sw;
    let minP = loB, aux = 0, lim = P;
    if (!mode) { req(b.length <= P, 'InvalidBoundary', abs); lim = b.length; req(loB <= lim, 'Truncated', abs + 2); }
    else if (leaf) { req(b[pb] === 3 && !b[pb + 1], 'InvalidTag', abs + pb); minP = u16(b, pb + 6); aux = u32(b, pb + 8); req(u16(b, pb + 4) === loB && loB <= minP && minP <= P && (aux === U32 || aux < pc), 'InvalidBoundary', abs + pb + 4); }
    else { req(b[pb] === 1, 'InvalidTag', abs + pb); req(b[pb + 1] === lvl, 'InvalidBoundary', abs + pb + 1); aux = u32(b, pb + 4); req(n >= 1 && loB <= P && aux < pc, 'InvalidBoundary', abs + pb + 2); }
    const sp: number[] = [];
    let cur = minP;
    for (let i = 0, po = 0, pl = 0; i < n; i++) {
      const sa = pb + hdr + i * sw, off = u16(b, sa), kl = u16(b, sa + 2), vl = leaf ? u16(b, sa + 4) : 0;
      const tot = leaf ? kl + vl : (req(u32(b, sa + 4) < pc, 'InvalidBoundary', abs + sa + 4), kl);
      if (!mode) { req(off === cur, 'InvalidBoundary', abs + sa); req(tot <= lim - cur, 'Truncated', abs + sa); cur += tot; }
      else { req(tot ? off >= minP && off + tot <= P : off <= P, 'InvalidBoundary', abs + sa); if (tot) sp.push(off * 65536 + off + tot); }
      const ak = pb + off, k = decodeNode(ks, sub(b, ak, ak + kl), abs + ak, 16, true);
      if (i) { const c = cmpB(po, pl, ak, kl); req(c < 0, c ? 'UnsortedKeys' : 'DuplicateKey', abs + ak); }
      if (lo) { const c = cmpB(ak, kl, lo[0], lo[1]); req(leaf ? c >= 0 : c > 0, 'UnsortedKeys', abs + ak); }
      if (hi) req(cmpB(ak, kl, hi[0], hi[1]) < 0, 'UnsortedKeys', abs + ak);
      if (leaf && !kb) onLeaf!(k, ak, kl, vl);
      po = ak; pl = kl;
    }
    if (!mode) req(cur === lim, 'InvalidBoundary', abs + cur);
    else { sp.sort((x, y) => x - y); for (let i = 1; i < sp.length; i++) req((sp[i - 1]! & 0xffff) <= (sp[i]! >>> 16), 'InvalidBoundary', abs + pb + 2); }
    return [n, aux];
  };
  const slot = (base: number, hdr: number, n: number) =>
    bsearch(n, (i) => { const sa = base + hdr + i * (hdr === 8 ? 8 : 6); return cmpLex(b, base + u16(b, sa), u16(b, sa + 2), kb!, 0, kb!.length); });
  const leafHit = (base: number, hdr: number, n: number): readonly [number, number] | null => {
    const [idx, ok] = slot(base, hdr, n);
    if (!ok) return null;
    const sa = base + hdr + idx * 6, off = base + u16(b, sa) + u16(b, sa + 2);
    return [off, off + u16(b, sa + 4)];
  };
  if (!b[0]) { const [n] = scan(0, 0, 0, null, null); return kb ? leafHit(0, 4, n) : null; }
  const [h, hdrCnt, pcnt, root] = pagedHdr(b, P, abs); pc = pcnt;
  let vis = 0, expNext = -1, emitted = 0;
  const walk = (pid: number, lvl: number, lo: KB, hi: KB): readonly [number, number] | null => {
    req(kb || vis++ < pc, 'InvalidBoundary', abs + 8);
    const pb = 16 + pid * P, [cnt, aux] = scan(pb, lvl ? 1 : 2, lvl, lo, hi);
    if (!lvl) {
      if (kb) return leafHit(pb, 12, cnt);
      if (expNext >= 0) req(expNext === pid, 'InvalidBoundary', abs + pb + 8);
      return expNext = aux, emitted += cnt, null;
    }
    const go = (c: number) => {
      const ls = pb + 8 + (c - 1) * 8;
      return walk(c ? u32(b, ls + 4) : u32(b, pb + 4), lvl - 1, c ? [pb + u16(b, ls), u16(b, ls + 2)] : lo, c < cnt ? [pb + u16(b, pb + 8 + c * 8), u16(b, pb + 10 + c * 8)] : hi);
    };
    if (kb) { const [idx, ok] = slot(pb, 8, cnt); return go(ok ? idx + 1 : idx); }
    for (let c = 0; c <= cnt; c++) go(c);
    return null;
  };
  const res = walk(root, h, null, null);
  if (!kb) { req(expNext === U32 && vis === pc, 'InvalidBoundary', abs + 8); req(emitted === hdrCnt, 'InvalidBoundary', abs + 4); }
  return res;
}

// --- Unified Blubber Decoder ---

export function decodeFixedFields(ff: readonly (readonly [string, AnySchema, number])[], b: Uint8Array, base: number, abs: number, d: number): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  let seg = '';
  try { for (const [n, fs, rel] of ff) { seg = n; out[n] = decodeNode(fs, sub(b, base + rel, base + rel + fs.fixedWidth!), abs + rel, d); } }
  catch (e) { prependErrorPath(e, seg); }
  return out;
}

export function decodeNode(s: AnySchema, b: Uint8Array, abs: number, depth: number, ko = false): unknown {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, r = a.r as number, fw = s.fixedWidth, d = depth - 1, len = b.length;
  const at = (fs: AnySchema, x: number, y: number, dd = d, k = false) => decodeNode(fs, sub(b, x, y), abs + x, dd, k);
  if (t <= 2) return reqLen(len, a.width, abs), readInt(b, 0, a.width, t === 2, ko);
  if (t === 3) return reqLen(len, 1, abs), req(b[0]! <= 1, 'InvalidBool', abs), b[0] === 1;
  if (t === 4) return reqLen(len, 32, abs), encodeBase58(b);
  if (t === 5) return decodeUtf8(b, abs);
  if (t >= 13) return reqLen(len, fw!, abs), rdFloat(t === 14, b, 0, abs);
  if (t === 10) return decodeNode(a.repr, b, abs, d, ko);
  if (t === 12) {
    const ew = a.elem.fixedWidth as number, out = new Array<unknown>(a.len);
    reqLen(len, fw!, abs);
    let i = 0;
    try { for (; i < a.len; i++) out[i] = at(a.elem, i * ew, (i + 1) * ew, d, ko); }
    catch (e) { prependErrorPath(e, i); }
    return out;
  }
  if (t === 6) {
    if (r === 2) reqLen(len, fw!, abs); else req(len >= 1, 'Truncated', abs);
    if (!b[0]) return r === 2 ? chkZero(b, 1, len, abs) : req(len === 1, 'InvalidBoundary', abs + 1), a.tagged ? { __option: 'None' } : null;
    req(b[0] === 1, 'InvalidTag', abs);
    const v = at(a.child, 1, len);
    return a.tagged ? { __option: 'Some', value: v } : v;
  }
  if (t === 7) {
    req(len >= 4, 'Truncated', abs);
    const count = u32(b, 0), elem = a.elem as AnySchema;
    if (!count) return reqLen(len, 4, abs), [];
    const out = new Array<unknown>(count);
    let idx = 0;
    try {
      if (r === 1) {
        const ew = elem.fixedWidth;
        if (ew !== null) {
          reqLen(len, chk32(4 + chk32(count * ew)), abs, 4); req(d > 0, 'DepthExceeded');
          for (; idx < count; idx++) out[idx] = at(elem, 4 + idx * ew, 4 + (idx + 1) * ew);
        } else {
          const ps = chk32(4 + chk32((count - 1) * 4)); req(len >= ps, 'Truncated', abs + len - ((len - 4) % 4));
          const plen = len - ps; valEnds(b, 4, count - 1, 4, plen, abs);
          for (let p = 0; idx < count; idx++) { const e = idx === count - 1 ? plen : u32(b, 4 + idx * 4); out[idx] = at(elem, ps + p, ps + e); p = e; }
        }
      } else {
        const [cc, cbase, tot] = chunkHdr(b, abs), isStr = (elem as any).t === 5;
        for (let c = 0; c < cc; c++) {
          const [, cs, n, w, ps, plen] = chunkStep(b, c, cc, count, cbase, tot, a.blockSize, abs);
          valEnds(b, cs + 2, n - 1, w ? 4 : 2, plen, abs, w);
          const pay = isStr ? sub(b, ps, ps + plen) : b, whole = isStr ? (req(d > 0, 'DepthExceeded'), decodeUtf8(pay, abs + ps)) : '', asc = isStr && whole.length === plen;
          for (let i = 0, p = 0; i < n; i++, idx++) {
            const e = i === n - 1 ? plen : w ? u32(b, cs + 2 + i * 4) : u16(b, cs + 2 + i * 2);
            if (isStr) {
              if (i < n - 1 && e > 0 && e < plen) req((pay[e]! & 0xc0) !== 0x80, 'InvalidUtf8', abs + ps + e);
              out[idx] = asc ? whole.slice(p, e) : DEC.decode(sub(pay, p, e));
            } else out[idx] = at(elem, ps + p, ps + e);
            p = e;
          }
        }
      }
    } catch (e) { prependErrorPath(e, idx); }
    return out;
  }
  if (t === 8) {
    const isSet = r >= 3, ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema), out: unknown[] = [];
    req(len >= 4, 'Truncated', abs);
    let idx = 0;
    try {
      if (r === 1 || r === 3) {
        const count = u32(b, 0);
        if (!count) reqLen(len, 4, abs);
        else {
          const [kw, vw, st, ext] = flatLayout(ks, vs, count);
          if (vw !== null) reqLen(len, ext, abs, 4);
          else { req(len >= ext, 'Truncated', abs + len - ((len - 4) % st)); req(valEnds(b, 4 + kw, count, st, len - ext, abs) === len - ext, 'InvalidBoundary', abs + ext - 4); }
          for (let pos = 4, prev = 0; idx < count; idx++, pos += st) {
            const k = at(ks, pos, pos + kw, 16, true);
            if (idx) { const c = cmpLex(b, pos - st, kw, b, pos, kw); req(c < 0, c ? 'UnsortedKeys' : 'DuplicateKey', abs + pos); }
            if (isSet) out.push(k);
            else { const [vs0, vs1] = vw !== null ? [pos + kw, pos + kw + vw] : [ext + prev, ext + (prev = u32(b, pos + kw))]; out.push([k, at(vs!, vs0, vs1)]); }
          }
        }
      } else pagedExec(ks, a.pageSize, b, abs, null, (k, off, kl, vl) => {
        if (!vs) { req(!vl, 'InvalidBoundary', abs + off + kl); out.push(k); }
        else out.push([k, at(vs, off + kl, off + kl + vl)]);
        idx++;
      });
    } catch (e) { prependErrorPath(e, idx); }
    return isSet ? (a.as === 'set' ? new Set(out) : out) : a.as === 'map' ? new Map(out as [unknown, unknown][]) : out;
  }
  if (t === 9) {
    const [ff, vf, fb] = getMeta<StructMeta>(s as StructSchema), nv = vf.length, ps = structHdr(b, fb, nv, abs);
    if (!nv) return decodeFixedFields(ff, b, 0, abs, d);
    const plen = len - ps; valEnds(b, fb, nv - 1, 4, plen, abs);
    const out = decodeFixedFields(ff, b, 0, abs, d);
    let seg = '';
    try { for (let i = 0, p = 0; i < nv; i++) { const [n, fs] = vf[i]!, e = i === nv - 1 ? plen : u32(b, fb + i * 4); seg = n; out[n] = at(fs, ps + p, ps + e); p = e; } }
    catch (e) { prependErrorPath(e, seg); }
    return out;
  }
  if (fw !== null) reqLen(len, fw, abs); else req(len >= 1, 'Truncated', abs);
  const v = getMeta<EnumMeta>(s as EnumSchema)[0][b[0]!]; req(v, 'InvalidTag', abs);
  if (!v.payload) return fw !== null ? chkZero(b, 1, len, abs) : req(len === 1, 'InvalidBoundary', abs + 1), { __kind: v.name };
  const pEnd = fw !== null ? 1 + v.payload.fixedWidth! : len;
  if (fw !== null) chkZero(b, pEnd, len, abs);
  let val: unknown;
  try { val = at(v.payload, 1, pEnd); } catch (e) { prependErrorPath(e, v.key); }
  return v.key !== undefined ? { __kind: v.name, [v.key]: val } : { __kind: v.name, ...(val as Record<string, unknown>) };
}

// --- Compact Single-Pass Blubber Encoder ---

const concat = (parts: Uint8Array[], head = 0): Uint8Array<ArrayBuffer> => {
  let tot = head;
  for (const p of parts) tot = chk32(tot + p.length);
  const out = U8(tot);
  for (let i = 0, c = head; i < parts.length; i++) { out.set(parts[i]!, c); c += parts[i]!.length; }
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

function buildPaged(raw: [Uint8Array, Uint8Array][], P: number): Uint8Array<ArrayBuffer> {
  const pages: Uint8Array[] = [];
  const mkPg = (kind: number, lvl: number, aux: number, items: any[], len = P): Uint8Array<ArrayBuffer> => {
    const pg = U8(len), leaf = kind !== 1, hdr = kind ? (leaf ? 12 : 8) : 4, sw = leaf ? 6 : 8, n = items.length;
    pg[0] = kind; pg[1] = lvl; w16(pg, 2, n);
    if (kind) w32(pg, hdr - 4, aux);
    if (kind === 3) w16(pg, 4, 12 + n * 6);
    let cur = kind ? P : 4 + n * 6;
    for (let j = 0; j < n; j++) {
      const [k, v] = items[j]!, kl = k.length, vl = leaf ? v.length : 0, sa = hdr + j * sw;
      const off = kind ? (cur -= kl + vl) : cur;
      pg.set(k, off); if (leaf) pg.set(v, off + kl);
      w16(pg, sa, off); w16(pg, sa + 2, kl); leaf ? w16(pg, sa + 4, vl) : w32(pg, sa + 4, v);
      if (!kind) cur += kl + vl;
    }
    return kind === 3 && w16(pg, 6, cur), pg;
  };
  let ilen = 4;
  for (const [k, v] of raw) ilen += 6 + k.length + v.length;
  if (raw.length <= 0xffff && ilen <= P - 8) return mkPg(0, 0, 0, raw, ilen);
  const group = <T>(arr: T[], init: number, cost: (x: T) => number, minG: number): T[][] => {
    const gs: T[][] = [];
    for (let i = 0; i < arr.length; ) {
      const g = [arr[i++]!];
      for (let u = init + (minG > 1 ? 0 : cost(g[0]!)); i < arr.length; i++) {
        const nd = cost(arr[i]!);
        if (g.length >= minG && u + nd > P) break;
        req(u + nd <= P, 'PageCapacity'); g.push(arr[i]!); u += nd;
      }
      if (g.length < minG && gs.length) { const p = gs[gs.length - 1]!; req(p.length > minG, 'PageCapacity'); g.unshift(p.pop()!); }
      gs.push(g);
    }
    return gs;
  };
  const leaves = group(raw, 12, ([k, v]) => 6 + k.length + v.length, 1);
  let nodes: [number, Uint8Array][] = leaves.map((sl, li) => [pages.push(mkPg(3, 0, li + 1 < leaves.length ? li + 1 : U32, sl)) - 1, sl[0]![0]]);
  let h = 0;
  while (nodes.length > 1) {
    req(++h <= 4, 'DepthExceeded');
    nodes = group(nodes, 8, ([, k]) => 8 + k.length, 2).map((g) => [pages.push(mkPg(1, h, g[0]![0], g.slice(1).map(([pid, sep]) => [sep, pid]))) - 1, g[0]![1]]);
  }
  const out = concat(pages, 16);
  out[0] = h; w16(out, 2, P); w32(out, 4, raw.length); w32(out, 8, pages.length); w32(out, 12, nodes[0]![0]);
  return out;
}

export function enc(s: AnySchema, val: unknown, depth: number, strict: boolean, ko = false): Uint8Array<ArrayBuffer> {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, r = a.r as number, fw = s.fixedWidth, d = depth - 1;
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
  if (t >= 13) {
    req(typeof val === 'number', 'InvalidFloat');
    if (val !== val) t === 14 ? FD.setBigUint64(0, 0x7ff8_0000_0000_0000n, true) : FD.setUint32(0, 0x7fc0_0000, true);
    else t === 14 ? FD.setFloat64(0, val, true) : FD.setFloat32(0, val, true);
    return FU.slice(0, fw!);
  }
  let seg: PathSegment = 0;
  if (t === 12) {
    req((Array.isArray(val) || (a.elem.t === 1 && a.elem.width === 1 && val instanceof Uint8Array)) && (val as ArrayLike<unknown>).length === a.len, 'InvalidBoundary');
    const arr = val as ArrayLike<unknown>, ew = a.elem.fixedWidth as number, out = U8(fw!);
    try { for (let i = 0; i < a.len; i++) { seg = i; out.set(enc(a.elem, arr[i], d, strict, ko), i * ew); } }
    catch (e) { prependErrorPath(e, seg); }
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
    const items = Array.isArray(val) ? val : r === 1 && (elem as any).t === 1 && (elem as any).width === 1 && val instanceof Uint8Array ? val : fail('InvalidSchema');
    const n = chk32(items.length);
    if (!n) return U8(4);
    const parts = new Array<Uint8Array>(n);
    try { for (let i = 0; i < n; i++) { seg = i; parts[i] = enc(elem, items[i], d, strict); } }
    catch (e) { prependErrorPath(e, seg); }
    if (r === 1) { const out = elem.fixedWidth !== null ? concat(parts, 4) : elidedPack(parts, 4); return w32(out, 0, n), out; }
    const B = a.blockSize as number, cc = Math.ceil(n / B), chunks: Uint8Array[] = [];
    for (let base = 0; base < n; base += B) {
      const sl = parts.slice(base, base + B);
      let plen = 0; for (const p of sl) plen = chk32(plen + p.length);
      const w = plen > 32767, ch = elidedPack(sl, 2, w);
      w16(ch, 0, sl.length | (w ? 0x8000 : 0)); chunks.push(ch);
    }
    const out = concat(chunks, chk32(8 + chk32((cc - 1) * 8)));
    w32(out, 0, n); w32(out, 4, cc);
    for (let c = 0, rel = 0; c < cc - 1; c++) { rel += chunks[c]!.length; w32(out, 8 + c * 8, (c + 1) * B); w32(out, 12 + c * 8, rel); }
    return out;
  }
  if (t === 8) {
    req(isObj(val) && Symbol.iterator in val);
    const isSet = r >= 3, paged = r === 2 || r === 4, ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema);
    const raw: [Uint8Array, Uint8Array][] = [];
    let idx = 0;
    try {
      for (const item of val as Iterable<unknown>) {
        seg = idx++;
        const kb = enc(ks, isSet ? item : (req(Array.isArray(item) && item.length >= 2), item[0]), 16, false, true);
        const vb = isSet ? EMPTY : enc(vs!, (item as unknown[])[1], d, strict);
        if (paged) req(6 + kb.length + vb.length <= a.pageSize - 12, 'PageCapacity');
        raw.push([kb, vb]);
      }
    } catch (e) { prependErrorPath(e, seg); }
    if (!raw.length) return U8(4);
    if (!strict) raw.sort((x, y) => cmpU8(x[0], y[0]));
    for (let i = 1; i < raw.length; i++) { const c = cmpU8(raw[i - 1]![0], raw[i]![0]); req(c < 0, strict && c > 0 ? 'UnsortedKeys' : 'DuplicateKey'); }
    if (paged) return buildPaged(raw, a.pageSize);
    const [kw, vw, st, dirEnd] = flatLayout(ks, vs, raw.length);
    const out = vw !== null ? U8(dirEnd) : concat(raw.map((x) => x[1]), dirEnd);
    w32(out, 0, raw.length);
    for (let i = 0, p = 4, cur = 0; i < raw.length; i++, p += st) {
      out.set(raw[i]![0], p);
      if (!isSet) vw !== null ? out.set(raw[i]![1], p + kw) : w32(out, p + kw, (cur += raw[i]![1].length));
    }
    return out;
  }
  if (t === 9) {
    req(isObj(val) && !Array.isArray(val));
    const [ff, vf, fb] = getMeta<StructMeta>(s as StructSchema), vps: Uint8Array[] = [];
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

// --- Unified View Engine (Checked-by-Default `viewAccount` + `viewAccountUnchecked`) ---

function viewNode(s: AnySchema, b: Uint8Array, abs: number, depth: number): unknown {
  req(depth > 0, 'DepthExceeded');
  const a = s as any, t = a.t as number, r = a.r as number, dec = () => decodeNode(s, b, abs, depth), val = () => { dec(); };
  if (t === 9) {
    const [, vf, fb, byName] = getMeta<StructMeta>(s as StructSchema), nv = vf.length, ps = structHdr(b, fb, nv, abs);
    const fspan = (f: string): readonly [AnySchema, number, number] => {
      const h = byName.get(f); req(h);
      return h[2] ? [h[0], h[1], h[1] + h[0].fixedWidth!] : [h[0], ...elidedAt(b, fb, h[1], nv, ps, b.length - ps, abs)];
    };
    return {
      bytes: b, validate: val, toObject: dec,
      slice: (f: string) => { const [, x, y] = fspan(f); return sub(b, x, y); },
      get: (f: string) => { const [fs, x, y] = fspan(f); try { return viewNode(fs, sub(b, x, y), abs + x, depth - 1); } catch (e) { prependErrorPath(e, f); } },
    };
  }
  if (t === 7) {
    req(b.length >= 4, 'Truncated', abs);
    const len = u32(b, 0), elem = a.elem as AnySchema, ew = r === 1 ? elem.fixedWidth : null;
    if (ew !== null) reqLen(b.length, chk32(4 + chk32(len * ew)), abs, 4); else if (!len) reqLen(b.length, 4, abs);
    const span = (i: number): readonly [number, number] => {
      req(inRange(i, 0, len - 1), 'IndexOutOfBounds');
      if (r === 1) {
        if (ew !== null) return [4 + i * ew, 4 + (i + 1) * ew];
        const ps = chk32(4 + chk32((len - 1) * 4)); req(b.length >= ps, 'Truncated', abs + 4);
        return elidedAt(b, 4, i, len, ps, b.length - ps, abs);
      }
      const [cc, cbase, tot] = chunkHdr(b, abs), [lo] = bsearch(cc - 1, (m) => (u32(b, 8 + m * 8) <= i ? -1 : 1));
      const [pC, cs, n, w, ps, plen] = chunkStep(b, lo, cc, len, cbase, tot, a.blockSize, abs);
      return elidedAt(b, cs + 2, i - pC, n, ps, plen, abs, w ? 4 : 2);
    };
    const v = {
      bytes: b, len, validate: val, toArray: dec,
      slice: (i: number) => { const [x, y] = span(i); return sub(b, x, y); },
      get: (i: number) => { const [x, y] = span(i); return viewNode(elem, sub(b, x, y), abs + x, depth - 1); },
      typedArray: () => {
        const et = (elem as any).t as number;
        const C = r === 1 && ew && ((et <= 2 && ew <= 8) || et >= 13) && (globalThis as any)[`${ew === 8 && et <= 2 ? 'Big' : ''}${et === 1 ? 'Uint' : et === 2 ? 'Int' : 'Float'}${ew * 8}Array`];
        req(C);
        if (et >= 13) dec();
        const raw = sub(b, 4, 4 + len * ew!), ok = LE && !(raw.byteOffset % ew!);
        return new C(ok ? raw.buffer : raw.slice().buffer, ok ? raw.byteOffset : 0, len);
      },
      *[Symbol.iterator]() { for (let i = 0; i < len; i++) yield v.get(i); },
    };
    return v;
  }
  if (t === 8) {
    req(b.length >= 4, 'Truncated', abs);
    const paged = r === 2 || r === 4, isSet = r >= 3, ks = a.key as AnySchema, vs = isSet ? null : (a.value as AnySchema);
    const len = paged ? (req(!b[1], 'InvalidFlags', abs + 1), !b[0] ? (req(b.length <= a.pageSize, 'InvalidBoundary', abs), u16(b, 2)) : pagedHdr(b, a.pageSize, abs)[1]) : u32(b, 0);
    const find = (k: unknown): readonly [number, number] | null => {
      const kb = enc(ks, k, 16, false, true);
      if (paged) return pagedExec(ks, a.pageSize, b, abs, kb);
      if (!len) return null;
      const [kw, vw, st, ext] = flatLayout(ks, vs, len);
      req(b.length >= ext, 'Truncated', abs + 4);
      const [mid, ok] = bsearch(len, (i) => cmpLex(b, 4 + i * st, kw, kb, 0, kw));
      if (!ok) return null;
      const pos = 4 + mid * st;
      if (vw !== null) return [pos + kw, pos + kw + vw];
      const p = mid ? u32(b, pos - st + kw) : 0, e = u32(b, pos + kw);
      return req(p <= e && e <= b.length - ext, 'InvalidBoundary', abs + pos + kw), [ext + p, ext + e];
    };
    const arr = (): any[] => { const d: any = dec(); return Array.isArray(d) ? d : [...d]; };
    const iter = () => arr().values();
    const o: any = { bytes: b, len, validate: val, has: (k: unknown) => { const sp = find(k); return sp ? (!isSet || (req(sp[0] === sp[1], 'InvalidBoundary', abs + sp[0]), true)) : false; }, [Symbol.iterator]: iter };
    return isSet
      ? Object.assign(o, { toArray: arr, values: iter })
      : Object.assign(o, { get: (k: unknown) => { const sp = find(k); return sp ? viewNode(vs!, sub(b, sp[0], sp[1]), abs + sp[0], depth - 1) : undefined; }, toEntries: arr, entries: iter, keys: () => arr().map((x) => x[0]).values() });
  }
  return dec();
}

const openV = (s: AnySchema, input: ReadonlyUint8Array | Uint8Array, chk: boolean, o?: DecodeOptions, acct?: AccountSchema<any, any>): any => {
  const b = asBytes(input).slice(), d = checkDepth(o?.maxDepth ?? acct?.maxDepth ?? 16, s.depth); chk32(b.length);
  const h = acct && parseEnvelope(b, acct.discriminator, acct.minAccountLen, s.fixedWidth !== null, b.length);
  const pay = h ? sub(b, 16, h.usedLen) : b, off = h ? 16 : 0;
  if (chk) decodeNode(s, pay, off, d);
  const v = viewNode(s, pay, off, d);
  return h ? { ...(v as object), usedLen: h.usedLen, storageLen: b.length, spareLen: b.length - h.usedLen, editGen: h.editGen } : v;
};

/** Open a checked-by-default view over a standalone Blubber value (validates full payload immediately). */
export const viewValue = <S extends AnySchema>(s: S, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): ValueView<S> => openV(s, b, true, o);
/** Open an unchecked lazy view over a standalone Blubber value (call `.validate()` for full check). */
export const viewValueUnchecked = <S extends AnySchema>(s: S, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): ValueView<S> => openV(s, b, false, o);
/** Open a checked-by-default view over a Blubber account (snapshots bytes, validates 16 B envelope + full payload). */
export const viewAccount = <F extends FieldMap>(a: AccountSchema<string, F>, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): AccountView<F> => openV(a.schema, b, true, o, a);
/** Open a lazy unchecked view over a Blubber account (validates 16 B envelope only; call `.validate()` for full check). */
export const viewAccountUnchecked = <F extends FieldMap>(a: AccountSchema<string, F>, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): AccountView<F> => openV(a.schema, b, false, o, a);

/** Binary-search a sorted decoded map entry array in `O(log n)` time using canonical wire key order. */
export function mapGet<K extends AnyKeySchema, V>(entries: readonly (readonly [Infer<K>, V])[], key: InferInput<K>, ks: K): V | undefined {
  const t = enc(ks, key, 16, false, true), [i, ok] = bsearch(entries.length, (m) => cmpU8(enc(ks, entries[m]![0], 16, false, true), t));
  return ok ? entries[i]![1] : undefined;
}
/** Check whether `key` exists in a sorted decoded map entry array in `O(log n)` time. */
export const mapHas = <K extends AnyKeySchema, V>(entries: readonly (readonly [Infer<K>, V])[], key: InferInput<K>, ks: K): boolean => mapGet(entries, key, ks) !== undefined;
