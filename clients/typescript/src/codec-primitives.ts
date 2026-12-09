import { base58, base64 } from '@scure/base';
import { BlubberError, type BlubberErrorKind } from './errors.js';

export type ReadonlyUint8Array<TArrayBuffer extends ArrayBufferLike = ArrayBufferLike> = Omit<
  Uint8Array<TArrayBuffer>,
  'copyWithin' | 'fill' | 'reverse' | 'set' | 'sort'
> & { readonly [n: number]: number };
export type Address<TAddress extends string = string> = TAddress & {
  readonly '__stringEncoding:@solana/kit': 'base58';
  readonly '__brand:@solana/kit': 'Address';
};
export type Base58EncodedBytes = string & { readonly '__stringEncoding:@solana/kit': 'base58' };
export type Base64EncodedBytes = string & { readonly '__stringEncoding:@solana/kit': 'base64' };

const DEC = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const ENC = new TextEncoder();
const NAN64 = 0x7ff8_0000_0000_0000n, NAN32 = 0x7fc0_0000;
const dv = (b: Uint8Array) => new DataView(b.buffer, b.byteOffset, b.byteLength);

export function fail(k: BlubberErrorKind, o?: number): never { throw new BlubberError(k, o ?? null); }
export function req(c: unknown, k: BlubberErrorKind = 'InvalidSchema', o?: number): asserts c { if (!c) fail(k, o); }
export const of = (...b: number[]): Uint8Array => new Uint8Array(b);
export const u8 = (n: number): Uint8Array<ArrayBuffer> => new Uint8Array(n);
export const asU8 = (b: ReadonlyUint8Array | Uint8Array): Uint8Array =>
  b.constructor === Uint8Array ? (b as Uint8Array) : new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
export const inR = (n: number, lo = 0, hi = 0xffff_ffff): boolean => Number.isSafeInteger(n) && n >= lo && n <= hi;
export const u32 = (n: number): number => (req(inR(n), 'ArithmeticOverflow'), n);
export const add = (a: number, b: number): number => u32(a + b);
export const mul = (a: number, b: number): number => u32(a * b);

export function cat(ps: readonly Uint8Array[]): Uint8Array {
  let n = 0, a = 0;
  for (const p of ps) n = add(n, p.length);
  const o = u8(n);
  for (const p of ps) { o.set(p, a); a += p.length; }
  return o;
}

export const r32 = (b: Uint8Array, i: number): number => dv(b).getUint32(i, true);
export const w32 = (o: Uint8Array, i: number, v: number): void => dv(o).setUint32(i, v, true);
export const b32 = (...vs: number[]): Uint8Array => { const b = u8(vs.length * 4); vs.forEach((v, i) => w32(b, i * 4, u32(v))); return b; };

export function readInt(b: Uint8Array, a: number, w: 1 | 2 | 4 | 8 | 16, s: boolean, k = false): number | bigint {
  let v = 0n;
  for (let i = 0; i < w; i++) v = (v << 8n) | BigInt(b[a + (k ? i : w - 1 - i)]! ^ (k && s && !i ? 0x80 : 0));
  if (s) v = BigInt.asIntN(w * 8, v);
  return w <= 4 ? Number(v) : v;
}

export function writeInt(o: Uint8Array, w: 1 | 2 | 4 | 8 | 16, s: boolean, val: number | bigint, k = false): void {
  req(w <= 4 ? Number.isSafeInteger(val) : typeof val === 'bigint');
  const bi = BigInt(val), lim = 1n << BigInt(w * 8 - (s ? 1 : 0));
  req(bi >= (s ? -lim : 0n) && bi < lim, 'ArithmeticOverflow');
  let u = BigInt.asUintN(w * 8, bi);
  for (let i = 0; i < w; i++, u >>= 8n) o[k ? w - 1 - i : i] = Number(u & 0xffn);
  if (k && s) o[0] = o[0]! ^ 0x80;
}

export function readFloat(b: Uint8Array, f64: boolean, a: number): number {
  const v = dv(b), x = f64 ? v.getFloat64(0, true) : v.getFloat32(0, true);
  req(!Number.isNaN(x) || (f64 ? v.getBigUint64(0, true) === NAN64 : v.getUint32(0, true) === NAN32), 'InvalidFloat', a);
  return x;
}

export function writeFloat(o: Uint8Array, f64: boolean, x: number): void {
  req(typeof x === 'number', 'InvalidFloat');
  const v = dv(o);
  if (Number.isNaN(x)) f64 ? v.setBigUint64(0, NAN64, true) : v.setUint32(0, NAN32, true);
  else f64 ? v.setFloat64(0, x, true) : v.setFloat32(0, x, true);
}

export function decodeUtf8(b: Uint8Array, a: number): string {
  try { return DEC.decode(b); } catch {}
  for (let i = 0, st = 0; i < b.length; i += st) {
    st = 0;
    for (let n = 1; n <= 4 && i + n <= b.length && !st; n++) try { DEC.decode(b.subarray(i, i + n)); st = n; } catch {}
    req(st, 'InvalidUtf8', a + i);
  }
  return fail('InvalidUtf8', a);
}

export function encodeUtf8(s: string): Uint8Array {
  req(typeof s === 'string' && (s as unknown as { isWellFormed(): boolean }).isWellFormed(), 'InvalidUtf8');
  const o = ENC.encode(s);
  return u32(o.length), o;
}

export const chkZero = (b: Uint8Array, s: number, a: number): void => { for (let i = s; i < b.length; i++) req(!b[i], 'InvalidPadding', a + i); };
export const hex = (b: ReadonlyUint8Array | Uint8Array): string => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
export const b58 = (b: ReadonlyUint8Array | Uint8Array): Base58EncodedBytes => base58.encode(asU8(b)) as Base58EncodedBytes;
export const b64 = (b: ReadonlyUint8Array | Uint8Array): Base64EncodedBytes => base64.encode(asU8(b)) as Base64EncodedBytes;

export function encAddr(s: string): Uint8Array {
  try { if (typeof s === 'string') { const o = base58.decode(s); if (o.length === 32) return o; } } catch {}
  return fail('InvalidSchema');
}

export function cmpBytes(a: Uint8Array, ao: number, b: Uint8Array, bo: number, n: number): -1 | 0 | 1 {
  for (let i = 0; i < n; i++) if (a[ao + i]! !== b[bo + i]!) return a[ao + i]! < b[bo + i]! ? -1 : 1;
  return 0;
}
