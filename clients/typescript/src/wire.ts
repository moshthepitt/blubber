import * as P from './codec-primitives.js';
import { req, type Address, type ReadonlyUint8Array } from './codec-primitives.js';
import { DEFAULT_MAX_DEPTH, MAX_DEPTH, type AnyKeySchema, type AnySchema, type Infer, type InferInput, type SignedSchema, type TaggedOption, type UnsignedSchema } from './schema.js';

export interface DecodeOptions { readonly maxDepth?: number; }
export interface EncodeOptions { readonly maxDepth?: number; readonly strictKeyOrder?: boolean; }

export const chkDepth = (d: number, sd = 0) => (req(P.inR(d, 1, MAX_DEPTH) && sd <= MAX_DEPTH), d);
const isInt = (s: AnySchema): s is UnsignedSchema<number> | UnsignedSchema<bigint> | SignedSchema<number> | SignedSchema<bigint> => s.kind === 'unsigned' || s.kind === 'signed';
const chkLen = (l: number, e: number, t: number, b: number) => { req(l >= e, 'Truncated', t); req(l === e, 'InvalidBoundary', b); };
const rCount = (b: Uint8Array, a: number) => (req(b.length >= 4, 'Truncated', a), P.r32(b, 0));
const alloc = (n: number, fn: (o: Uint8Array) => void) => { const o = P.u8(n); fn(o); return o; };
const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object';

export const encodeKey = <K extends AnyKeySchema>(k: K, v: InferInput<K>): Uint8Array =>
  isInt(k)
    ? alloc(k.width, (o) => P.writeInt(o, k.width, k.kind === 'signed', v as number | bigint, true))
    : encodeNode(k, v, 1, false);

function readEnds(b: Uint8Array, s: number, n: number, st: number, off: number, pl: number, a: number): Uint32Array {
  const es = new Uint32Array(n);
  for (let i = 0, p = 0; i < n; i++) {
    const at = s + i * st + off, e = P.r32(b, at);
    req(e >= p && e <= pl, 'InvalidBoundary', a + at);
    es[i] = p = e;
  }
  return es;
}

function decElided<T>(b: Uint8Array, dir: number, n: number, a: number, fn: (sl: Uint8Array, off: number, i: number) => T): T[] {
  if (!n) return chkLen(b.length, dir, a, a + dir), [];
  const ps = P.add(dir, P.mul(n - 1, 4));
  req(b.length >= ps, 'Truncated', a + dir + Math.floor((b.length - dir) / 4) * 4);
  const pl = b.length - ps, es = readEnds(b, dir, n - 1, 4, 0, pl, a), o: T[] = [];
  for (let i = 0, p = 0; i < n; i++) { const e = i === n - 1 ? pl : es[i]!; o.push(fn(b.subarray(ps + p, ps + e), a + ps + p, i)); p = e; }
  return o;
}

export function decodeNode(s: AnySchema, b: Uint8Array, a: number, d: number): unknown {
  P.u32(b.length);
  req(d > 0, 'DepthExceeded');
  const k = s.kind, sub = d - 1;
  if (k === 'str') return P.decodeUtf8(b, a);
  if (s.fixedWidth !== null && k !== 'struct' && k !== 'enum' && k !== 'fixedOption') chkLen(b.length, s.fixedWidth, a, a + s.fixedWidth);
  if (isInt(s)) return P.readInt(b, 0, s.width, s.kind === 'signed');
  if (k === 'bool') return req(b[0]! <= 1, 'InvalidBool', a), b[0]! === 1;
  if (k === 'f32' || k === 'f64') return P.readFloat(b, k === 'f64', a);
  if (k === 'raw') return s.ad ? (P.b58(b) as unknown as Address) : b.slice();
  if (k === 'list') {
    const n = rCount(b, a), ew = s.child.fixedWidth;
    if (ew === null) return decElided(b, 4, n, a, (sl, o) => decodeNode(s.child, sl, o, sub));
    const e = P.add(4, P.mul(n, ew));
    chkLen(b.length, e, a + 4, a + e);
    if (s.rb) return req(!n || sub, 'DepthExceeded'), b.slice(4, e);
    const o: unknown[] = [];
    for (let i = 0, p = 4; i < n; i++, p += ew) o.push(decodeNode(s.child, b.subarray(p, p + ew), a + p, sub));
    return o;
  }
  if (k === 'map') {
    const n = rCount(b, a);
    if (!n) return chkLen(b.length, 4, a, a + 4), [];
    const ks = s.key, kw = ks.fixedWidth, vw = s.value.fixedWidth, st = P.add(kw, vw ?? 4), ext = P.add(4, P.mul(n, st));
    let es: Uint32Array | null = null;
    if (vw !== null) chkLen(b.length, ext, a + 4, a + ext);
    else {
      req(b.length >= ext, 'Truncated', a + b.length - ((b.length - 4) % st));
      const pl = b.length - ext;
      es = readEnds(b, 4, n, st, kw, pl, a);
      req(es[n - 1]! === pl, 'InvalidBoundary', a + ext - 4);
    }
    const o: [unknown, unknown][] = [];
    for (let i = 0, at = 4; i < n; i++, at += st) {
      const ky = isInt(ks) ? P.readInt(b, at, ks.width, ks.kind === 'signed', true) : decodeNode(ks, b.subarray(at, at + kw), a + at, 1);
      if (i) { const c = P.cmpBytes(b, at - st, b, at, kw); req(c < 0, c ? 'UnsortedKeys' : 'DuplicateKey', a + at); }
      o.push([ky, 0]);
    }
    for (let i = 0, p = 0; i < n; i++) {
      const s0 = vw !== null ? 4 + i * st + kw : ext + p, e0 = vw !== null ? s0 + vw : ext + (p = es![i]!);
      o[i]![1] = decodeNode(s.value, b.subarray(s0, e0), a + s0, sub);
    }
    return o;
  }
  if (k === 'option' || k === 'fixedOption') {
    const fw = s.fixedWidth;
    fw !== null ? chkLen(b.length, fw, a, a + fw) : req(b.length, 'Truncated', a);
    const t = b[0]!;
    if (!t) return (fw !== null ? P.chkZero(b, 1, a) : chkLen(b.length, 1, a, a + 1)), s.tagged ? { __option: 'None' } : null;
    req(t === 1, 'InvalidTag', a);
    if (fw === null && s.child.fixedWidth !== null) chkLen(b.length, P.add(1, s.child.fixedWidth), a + 1, a + 1 + s.child.fixedWidth);
    const v = decodeNode(s.child, b.subarray(1), a + 1, sub);
    return s.tagged ? { __option: 'Some', value: v } : v;
  }
  if (k === 'struct') {
    req(b.length >= s.fb, 'Truncated', a);
    const o: Record<string, unknown> = {};
    for (const [n, fs, at] of s.ff) o[n] = decodeNode(fs, b.subarray(at, at + fs.fixedWidth!), a + at, sub);
    decElided(b, s.fb, s.vf.length, a, (sl, at, i) => { const [n, fs] = s.vf[i]!; o[n] = decodeNode(fs, sl, at, sub); });
    return o;
  }
  req(b.length, 'Truncated', a);
  const v = s.variants.find((x) => x.tag === b[0]!);
  req(v, 'InvalidTag', a);
  const p = v.payload, pw = p ? p.fixedWidth : 0, ew = s.fixedWidth ?? (pw !== null ? P.add(1, pw) : null);
  const e = ew !== null ? (chkLen(b.length, ew, a + 1, a + ew), 1 + pw!) : b.length;
  const c = p ? decodeNode(p, b.subarray(1, e), a + 1, sub) : null;
  if (e < b.length) P.chkZero(b, e, a);
  return !p ? { __kind: v.name } : v.key ? { __kind: v.name, [v.key]: c } : { __kind: v.name, ...(c as Record<string, unknown>) };
}

const encElided = (ps: readonly Uint8Array[]) =>
  ps.length ? P.cat([alloc((ps.length - 1) * 4, (d) => { for (let i = 0, e = 0; i + 1 < ps.length; i++) P.w32(d, i * 4, (e = P.add(e, ps[i]!.length))); }), ...ps]) : P.u8(0);
const encTag = (t: number, c: Uint8Array, fw: number | null) => alloc(fw ?? P.add(1, c.length), (o) => { o[0] = t; o.set(c, 1); });

export function encodeNode(s: AnySchema, v: unknown, d: number, sk: boolean): Uint8Array {
  req(d > 0, 'DepthExceeded');
  const k = s.kind, sub = d - 1;
  if (isInt(s)) return alloc(s.width, (o) => P.writeInt(o, s.width, s.kind === 'signed', v as number | bigint));
  if (k === 'bool') return req(typeof v === 'boolean', 'InvalidBool'), P.of(v ? 1 : 0);
  if (k === 'f32' || k === 'f64') return alloc(s.fixedWidth, (o) => P.writeFloat(o, k === 'f64', v as number));
  if (k === 'raw') { if (s.ad) return P.encAddr(v as string); const r = P.asU8(v as ReadonlyUint8Array | Uint8Array); req(r.length === s.width, 'InvalidBoundary'); return r.slice(); }
  if (k === 'str') return P.encodeUtf8(v as string);
  if (k === 'list') {
    if (s.rb) { const r = P.asU8(v as ReadonlyUint8Array | Uint8Array); req(!r.length || sub, 'DepthExceeded'); return P.cat([P.b32(r.length), r]); }
    req(Array.isArray(v));
    const ps = v.map((x) => encodeNode(s.child, x, sub, sk));
    return P.cat([P.b32(ps.length), s.child.fixedWidth !== null ? P.cat(ps) : encElided(ps)]);
  }
  if (k === 'map') {
    req(isObj(v) && Symbol.iterator in v);
    const rs = Array.from(v as Iterable<readonly [unknown, unknown]>, ([rk, rv]) => [encodeKey(s.key, rk as never), rv] as const), kw = s.key.fixedWidth, vw = s.value.fixedWidth;
    if (!sk) rs.sort((a, b) => P.cmpBytes(a[0], 0, b[0], 0, kw));
    const h: Uint8Array[] = [P.b32(rs.length)], tl: Uint8Array[] = [];
    for (let i = 0, e = 0; i < rs.length; i++) {
      const [kb, rv] = rs[i]!;
      if (i) { const c = P.cmpBytes(rs[i - 1]![0], 0, kb, 0, kw); req(c < 0, c ? 'UnsortedKeys' : 'DuplicateKey'); }
      const vb = encodeNode(s.value, rv, sub, sk);
      h.push(kb, vw !== null ? vb : P.b32((e = P.add(e, vb.length))));
      if (vw === null) tl.push(vb);
    }
    return P.cat([...h, ...tl]);
  }
  if (k === 'option' || k === 'fixedOption') {
    if (s.tagged) {
      const t = v as TaggedOption<unknown>;
      req(isObj(t) && (t.__option === 'None' || t.__option === 'Some'), 'InvalidTag');
      return t.__option === 'Some' ? encTag(1, encodeNode(s.child, t.value, sub, sk), s.fixedWidth) : P.u8(s.fixedWidth ?? 1);
    }
    return v != null ? encTag(1, encodeNode(s.child, v, sub, sk), s.fixedWidth) : P.u8(s.fixedWidth ?? 1);
  }
  if (k === 'struct') {
    req(isObj(v));
    const fx = alloc(s.fb, (o) => { for (const [n, fs, at] of s.ff) o.set(encodeNode(fs, v[n], sub, sk), at); });
    return s.vf.length ? P.cat([fx, encElided(s.vf.map(([n, fs]) => encodeNode(fs, v[n], sub, sk)))]) : fx;
  }
  const vr = isObj(v) ? s.variants.find((x) => x.name === v.__kind) : undefined;
  req(vr, 'InvalidTag');
  return encTag(vr.tag, vr.payload ? encodeNode(vr.payload, vr.key ? (v as Record<string, unknown>)[vr.key] : v, sub, sk) : P.u8(0), s.fixedWidth);
}

export const decodeValue = <S extends AnySchema>(s: S, b: ReadonlyUint8Array | Uint8Array, o?: DecodeOptions): Infer<S> =>
  decodeNode(s, P.asU8(b), 0, chkDepth(o?.maxDepth ?? DEFAULT_MAX_DEPTH, s.depth)) as Infer<S>;
export const encodeValue = <S extends AnySchema>(s: S, v: InferInput<S>, o?: EncodeOptions): Uint8Array =>
  encodeNode(s, v, chkDepth(o?.maxDepth ?? DEFAULT_MAX_DEPTH, s.depth), o?.strictKeyOrder === true);
export function mapGet<K extends AnyKeySchema, V>(es: readonly (readonly [Infer<K>, V])[], key: InferInput<K>, ks: K): V | undefined {
  const nd = encodeKey(ks, key);
  for (let lo = 0, hi = es.length - 1; lo <= hi;) {
    const m = (lo + hi) >>> 1, c = P.cmpBytes(encodeKey(ks, es[m]![0] as InferInput<K>), 0, nd, 0, ks.fixedWidth);
    if (!c) return es[m]![1];
    c < 0 ? (lo = m + 1) : (hi = m - 1);
  }
  return undefined;
}
export const blubberJsonReplacer = (_k: string, v: unknown): unknown =>
  typeof v === 'bigint' ? v.toString() : v instanceof Uint8Array ? P.hex(v) : v;
