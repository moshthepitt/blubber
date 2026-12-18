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

export const bufView = (b: Uint8Array): DataView => new DataView(b.buffer);

export function fail(kind: BlubberErrorKind, offset?: number | null, detail?: string): never {
  throw new BlubberError(kind, offset, detail);
}

export function req(
  condition: unknown,
  kind: BlubberErrorKind = 'InvalidSchema',
  offset?: number | null,
  detail?: string,
): asserts condition {
  if (!condition) fail(kind, offset, detail);
}

export const asUint8Array = (bytes: ReadonlyUint8Array | Uint8Array): Uint8Array => (
  req(bytes instanceof Uint8Array),
  new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
);

export const hasOwn = Object.hasOwn;
export const isObj = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object';

const isSafeInt = Number.isSafeInteger;

export const inRange = (value: number, lo = 0, hi = 0xffff_ffff): boolean =>
  isSafeInt(value) && value >= lo && value <= hi;

export const checkU32 = (value: number): number => (req(inRange(value), 'ArithmeticOverflow'), value);
export const addU32 = (a: number, b: number): number => checkU32(a + b);
export const mulU32 = (a: number, b: number): number => checkU32(a * b);

export const readU32LE = (b: Uint8Array, o: number): number =>
  (b[o]! | (b[o + 1]! << 8) | (b[o + 2]! << 16) | (b[o + 3]! << 24)) >>> 0;

export const writeU32LE = (b: Uint8Array, o: number, v: number): void => {
  b[o] = v;
  b[o + 1] = v >>> 8;
  b[o + 2] = v >>> 16;
  b[o + 3] = v >>> 24;
};

export function readInt(
  bytes: Uint8Array,
  at: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  keyOrder: boolean,
): number | bigint {
  const le = !keyOrder;
  const bits = width * 8;
  let v = 0n;
  for (let i = 0; i < width; i++) v = (v << 8n) | BigInt(bytes[at + (le ? width - 1 - i : i)]!);
  if (keyOrder && signed) v ^= 1n << BigInt(bits - 1);
  const out = signed ? BigInt.asIntN(bits, v) : v;
  return width <= 4 ? Number(out) : out;
}

export function writeInt(
  out: Uint8Array | null,
  at: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  value: number | bigint,
  keyOrder: boolean,
): void {
  const bits = width * 8;
  const small = width <= 4;
  const ok = small ? isSafeInt(value) : typeof value === 'bigint';
  const lim = ok ? 1n << BigInt(bits - +signed) : 0n;
  const big = ok ? BigInt(value as number | bigint) : 0n;
  if (!ok || big < (signed ? -lim : 0n) || big >= lim) {
    fail(ok ? 'ArithmeticOverflow' : 'InvalidSchema', null, `${ok ? 'out of' : 'expected'} ${signed ? 'i' : 'u'}${bits}`);
  }
  if (!out) return;
  const le = !keyOrder;
  let u = keyOrder && signed ? big ^ (1n << BigInt(bits - 1)) : big;
  for (let i = 0; i < width; i++, u >>= 8n) out[at + (le ? i : width - 1 - i)] = Number(u & 255n);
}

export function decodeUtf8(bytes: Uint8Array, absOffset: number): string {
  try {
    return UTF8_DECODER.decode(bytes);
  } catch {}
  for (let i = 0; ; ) {
    const b = bytes[i]!;
    let n = b < 0x80 ? 1 : b < 0xc2 || b > 0xf4 ? 0 : b < 0xe0 ? 2 : b < 0xf0 ? 3 : 4;
    const b1 = bytes[i + 1]!;
    const lo = b === 0xe0 ? 0xa0 : b === 0xf0 ? 0x90 : 0x80;
    const hi = b === 0xed ? 0x9f : b === 0xf4 ? 0x8f : 0xbf;
    if (i + n > bytes.length || (n > 1 && (b1 < lo || b1 > hi))) n = 0;
    for (let j = 2; j < n; j++) if ((bytes[i + j]! & 0xc0) !== 0x80) n = 0;
    req(n, 'InvalidUtf8', absOffset + i);
    i += n;
  }
}

export function utf8Encode(value: string, out?: Uint8Array | null, at = 0): number {
  req(typeof value === 'string' && value.isWellFormed(), 'InvalidUtf8');
  return out ? UTF8_ENCODER.encodeInto(value, out.subarray(at)).written : checkU32(UTF8_ENCODER.encode(value).length);
}

export const encodeUtf8 = (value: string): Uint8Array => (utf8Encode(value), UTF8_ENCODER.encode(value));

export const checkZeroPadding = (bytes: Uint8Array, start: number, end: number, absBase: number): void => {
  for (let i = start; i < end; i++) req(!bytes[i], 'InvalidPadding', absBase + i);
};

export const toHex = (bytes: ReadonlyUint8Array | Uint8Array): string =>
  Array.from(bytes as Uint8Array, (b) => (256 | b).toString(16).slice(1)).join('');

export const encodeBase58 = base58.encode as (bytes: Uint8Array) => Base58EncodedBytes;

export const encodeBase64 = base64.encode as (bytes: Uint8Array) => Base64EncodedBytes;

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
