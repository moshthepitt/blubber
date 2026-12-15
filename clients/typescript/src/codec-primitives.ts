import { base58, base64 } from '@scure/base';
import { BlubberError, type BlubberErrorKind } from './errors.js';

/** Read-only byte slice view accepted by Blubber decoders (compatible with `@solana/codecs-core`). */
export type ReadonlyUint8Array<TArrayBuffer extends ArrayBufferLike = ArrayBufferLike> = Omit<
  Uint8Array<TArrayBuffer>,
  'copyWithin' | 'fill' | 'reverse' | 'set' | 'sort'
> & { readonly [n: number]: number };

/** Base58-encoded Solana address string structurally compatible with `@solana/kit` `Address`. */
export type Address<TAddress extends string = string> = TAddress & {
  readonly '__stringEncoding:@solana/kit': 'base58';
  readonly '__brand:@solana/kit': 'Address';
};

/** Base58-encoded byte string compatible with `@solana/kit` `memcmp` filters. */
export type Base58EncodedBytes = string & { readonly '__stringEncoding:@solana/kit': 'base58' };

/** Base64-encoded byte string compatible with `@solana/kit` `memcmp` filters. */
export type Base64EncodedBytes = string & { readonly '__stringEncoding:@solana/kit': 'base64' };

const UTF8_DECODER = /* @__PURE__ */ new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const UTF8_ENCODER = /* @__PURE__ */ new TextEncoder();
const SIGN_BIT_64 = 1n << 63n;

export const bufView = (b: Uint8Array): DataView => new DataView(b.buffer);

export function fail(kind: BlubberErrorKind, offset?: number | null, detail?: string): never {
  throw new BlubberError(kind, offset ?? null, detail);
}

export function req(
  condition: unknown,
  kind: BlubberErrorKind = 'InvalidSchema',
  offset?: number | null,
  detail?: string,
): asserts condition {
  if (!condition) fail(kind, offset, detail);
}

export const bytesOf = (...values: number[]): Uint8Array => new Uint8Array(values);
export const allocBytes = (length: number): Uint8Array<ArrayBuffer> => new Uint8Array(length);

export const asUint8Array = (bytes: ReadonlyUint8Array | Uint8Array): Uint8Array => {
  req(bytes instanceof Uint8Array);
  return bytes.constructor === Uint8Array
    ? (bytes as Uint8Array)
    : new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
};

const isSafeInt = Number.isSafeInteger;

export const inRange = (value: number, lo = 0, hi = 0xffff_ffff): boolean =>
  isSafeInt(value) && value >= lo && value <= hi;

export const checkU32 = (value: number): number => (req(inRange(value), 'ArithmeticOverflow'), value);
export const addU32 = (a: number, b: number): number => checkU32(a + b);
export const mulU32 = (a: number, b: number): number => checkU32(a * b);

export function concatBytes(parts: readonly Uint8Array[]): Uint8Array {
  let total = 0;
  for (const part of parts) total = addU32(total, part.length);
  const out = allocBytes(total);
  for (let i = 0, c = 0; i < parts.length; c += parts[i++]!.length) out.set(parts[i]!, c);
  return out;
}

export const readU32LE = (b: Uint8Array, o: number): number =>
  (b[o]! | (b[o + 1]! << 8) | (b[o + 2]! << 16) | (b[o + 3]! << 24)) >>> 0;

export const writeU32LE = (b: Uint8Array, o: number, v: number): void => {
  b[o] = v;
  b[o + 1] = v >>> 8;
  b[o + 2] = v >>> 16;
  b[o + 3] = v >>> 24;
};

export const encodeU32s = (...values: number[]): Uint8Array => {
  const out = allocBytes(values.length * 4);
  for (let i = 0; i < values.length; i++) writeU32LE(out, i * 4, checkU32(values[i]!));
  return out;
};

export function checkInt(width: 1 | 2 | 4 | 8 | 16, signed: boolean, value: unknown): void {
  const bits = width * 8;
  const shift = bits - (signed ? 1 : 0);
  const small = width <= 4;
  const ok = small ? isSafeInt(value) : typeof value === 'bigint';
  const lim = ok ? (small ? 2 ** shift : 1n << BigInt(shift)) : 0;
  if (!ok || (value as number) < (signed ? -(lim as number) : 0) || (value as number) >= (lim as number)) {
    fail(ok ? 'ArithmeticOverflow' : 'InvalidSchema', null, `${ok ? 'out of' : 'expected'} ${signed ? 'i' : 'u'}${bits}`);
  }
}

export function readInt(
  bytes: Uint8Array,
  at: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  keyOrder: boolean,
  dv: DataView,
): number | bigint {
  const le = !keyOrder;
  const flip = keyOrder && signed;
  const bits = width * 8;
  if (width <= 4) {
    let raw = 0;
    for (let i = 0; i < width; i++) raw = (raw << 8) | bytes[at + (le ? width - 1 - i : i)]!;
    const s = 32 - bits;
    return signed ? ((raw << s) ^ (flip ? 1 << 31 : 0)) >> s : raw >>> 0;
  }
  const off = bytes.byteOffset + at;
  const w16 = width === 16;
  let hi = dv.getBigUint64(off + (w16 && le ? 8 : 0), le);
  if (flip) hi ^= SIGN_BIT_64;
  const top = signed ? BigInt.asIntN(64, hi) : hi;
  return w16 ? (top << 64n) | dv.getBigUint64(off + (le ? 0 : 8), le) : top;
}

export function writeInt(
  out: Uint8Array,
  at: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  value: number | bigint,
  keyOrder: boolean,
  dv: DataView,
): void {
  checkInt(width, signed, value);
  const le = !keyOrder;
  const flip = keyOrder && signed;
  const bits = width * 8;
  if (width <= 4) {
    const u = (value as number) ^ (flip ? 1 << (bits - 1) : 0);
    for (let i = 0; i < width; i++) out[at + (le ? i : width - 1 - i)] = u >>> (i * 8);
    return;
  }
  const w16 = width === 16;
  let hi = w16 ? (value as bigint) >> 64n : (value as bigint);
  if (flip) hi ^= SIGN_BIT_64;
  dv.setBigUint64(at + (w16 && le ? 8 : 0), hi, le);
  if (w16) dv.setBigUint64(at + (le ? 0 : 8), value as bigint, le);
}

export function decodeUtf8(bytes: Uint8Array, absOffset: number): string {
  try {
    return UTF8_DECODER.decode(bytes);
  } catch {}
  for (let i = 0; ; ) {
    let step = 0;
    for (let len = 1; len <= 4 && i + len <= bytes.length && !step; len++) {
      try {
        UTF8_DECODER.decode(bytes.subarray(i, i + len));
        step = len;
      } catch {}
    }
    req(step, 'InvalidUtf8', absOffset + i);
    i += step;
  }
}

export function encodeUtf8(value: string): Uint8Array {
  req(typeof value === 'string' && value.isWellFormed(), 'InvalidUtf8');
  const encoded = UTF8_ENCODER.encode(value);
  checkU32(encoded.length);
  return encoded;
}

export const checkZeroPadding = (bytes: Uint8Array, start: number, end: number, absBase: number): void => {
  for (let i = start; i < end; i++) req(!bytes[i], 'InvalidPadding', absBase + i);
};

export const toHex = (bytes: ReadonlyUint8Array | Uint8Array): string => {
  let out = '';
  for (let i = 0; i < bytes.length; i++) out += (256 | bytes[i]!).toString(16).slice(1);
  return out;
};

export const encodeBase58 = (bytes: Uint8Array): Base58EncodedBytes => base58.encode(bytes) as Base58EncodedBytes;

export const encodeBase64 = (bytes: Uint8Array): Base64EncodedBytes => base64.encode(bytes) as Base64EncodedBytes;

export function encodeAddress(value: string): Uint8Array {
  try {
    const decoded = base58.decode(value);
    if (decoded.length === 32) return decoded;
  } catch {}
  return fail('InvalidSchema');
}

export function compareBytes(a: Uint8Array, ao: number, b: Uint8Array, bo: number, len: number): -1 | 0 | 1 {
  for (let i = 0; i < len; i++) {
    const x = a[ao + i]!;
    const y = b[bo + i]!;
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}
