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
const CANONICAL_NAN_F64 = 0x7ff8_0000_0000_0000n;
const CANONICAL_NAN_F32 = 0x7fc0_0000;
const FLOAT_SCRATCH = /* @__PURE__ */ new Uint8Array(8);
const FLOAT_VIEW = /* @__PURE__ */ new DataView(FLOAT_SCRATCH.buffer);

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

export const inRange = (value: number, lo = 0, hi = 0xffff_ffff): boolean =>
  Number.isSafeInteger(value) && value >= lo && value <= hi;

export const checkU32 = (value: number): number => (req(inRange(value), 'ArithmeticOverflow'), value);
export const addU32 = (a: number, b: number): number => checkU32(a + b);
export const mulU32 = (a: number, b: number): number => checkU32(a * b);

export function concatBytes(parts: readonly Uint8Array[]): Uint8Array {
  let total = 0;
  for (const part of parts) total = addU32(total, part.length);
  const out = allocBytes(total);
  let cursor = 0;
  for (const part of parts) {
    out.set(part, cursor);
    cursor += part.length;
  }
  return out;
}

export const readU32LE = (bytes: Uint8Array, offset: number): number =>
  (bytes[offset]! | (bytes[offset + 1]! << 8) | (bytes[offset + 2]! << 16) | (bytes[offset + 3]! << 24)) >>> 0;

export const writeU32LE = (out: Uint8Array, offset: number, value: number): void => {
  out[offset] = value;
  out[offset + 1] = value >>> 8;
  out[offset + 2] = value >>> 16;
  out[offset + 3] = value >>> 24;
};

export const encodeU32s = (...values: number[]): Uint8Array => {
  const out = allocBytes(values.length * 4);
  values.forEach((v, i) => writeU32LE(out, i * 4, checkU32(v)));
  return out;
};

export function checkInt(width: 1 | 2 | 4 | 8 | 16, signed: boolean, value: unknown): void {
  const bits = width * 8;
  const shift = bits - (signed ? 1 : 0);
  const name = `${signed ? 'i' : 'u'}${bits}`;
  const small = width <= 4;
  req(small ? Number.isSafeInteger(value) : typeof value === 'bigint', 'InvalidSchema', null, `expected ${name}`);
  const lim = small ? 2 ** shift : 1n << BigInt(shift);
  req(
    (value as number) >= (signed ? -(lim as number) : 0) && (value as number) < (lim as number),
    'ArithmeticOverflow',
    null,
    `out of ${name}`,
  );
}

export function readInt(
  bytes: Uint8Array,
  offset: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  keyOrder = false,
): number | bigint {
  if (!keyOrder && width <= 4) {
    let raw = 0;
    for (let i = width; i--; ) raw = (raw << 8) | bytes[offset + i]!;
    const shift = 32 - width * 8;
    return signed ? (raw << shift) >> shift : raw >>> 0;
  }
  let val = 0n;
  for (let i = 0; i < width; i++) {
    val = (val << 8n) | BigInt(bytes[offset + (keyOrder ? i : width - 1 - i)]! ^ (keyOrder && signed && !i ? 0x80 : 0));
  }
  const res = signed ? BigInt.asIntN(width * 8, val) : val;
  return width <= 4 ? Number(res) : res;
}

export function writeInt(
  out: Uint8Array,
  offset: number,
  width: 1 | 2 | 4 | 8 | 16,
  signed: boolean,
  value: number | bigint,
  keyOrder = false,
): void {
  checkInt(width, signed, value);
  if (!keyOrder && width <= 4) {
    for (let i = 0, u = (value as number) >>> 0; i < width; i++) out[offset + i] = u >>> (i * 8);
    return;
  }
  let u = BigInt.asUintN(width * 8, BigInt(value));
  for (let i = 0; i < width; i++, u >>= 8n) out[offset + (keyOrder ? width - 1 - i : i)] = Number(u & 0xffn);
  if (keyOrder && signed) out[offset] = out[offset]! ^ 0x80;
}

export function readFloat(bytes: Uint8Array, offset: number, isF64: boolean, absOffset: number): number {
  for (let i = isF64 ? 8 : 4; i--; ) FLOAT_SCRATCH[i] = bytes[offset + i]!;
  const value = isF64 ? FLOAT_VIEW.getFloat64(0, true) : FLOAT_VIEW.getFloat32(0, true);
  if (Number.isNaN(value)) {
    req(
      isF64 ? FLOAT_VIEW.getBigUint64(0, true) === CANONICAL_NAN_F64 : FLOAT_VIEW.getUint32(0, true) === CANONICAL_NAN_F32,
      'InvalidFloat',
      absOffset,
    );
  }
  return value;
}

export function writeFloat(out: Uint8Array, offset: number, isF64: boolean, value: number): void {
  req(typeof value === 'number', 'InvalidFloat');
  Number.isNaN(value)
    ? isF64
      ? FLOAT_VIEW.setBigUint64(0, CANONICAL_NAN_F64, true)
      : FLOAT_VIEW.setUint32(0, CANONICAL_NAN_F32, true)
    : isF64
      ? FLOAT_VIEW.setFloat64(0, value, true)
      : FLOAT_VIEW.setFloat32(0, value, true);
  for (let i = isF64 ? 8 : 4; i--; ) out[offset + i] = FLOAT_SCRATCH[i]!;
}

export function decodeUtf8(bytes: Uint8Array, absOffset: number): string {
  try {
    return UTF8_DECODER.decode(bytes);
  } catch {}
  for (let i = 0, step = 0; i < bytes.length; i += step) {
    step = 0;
    for (let len = 1; len <= 4 && i + len <= bytes.length && !step; len++) {
      try {
        UTF8_DECODER.decode(bytes.subarray(i, i + len));
        step = len;
      } catch {}
    }
    req(step, 'InvalidUtf8', absOffset + i);
  }
  return '';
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

export const toHex = (bytes: ReadonlyUint8Array | Uint8Array): string =>
  Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');

export const encodeBase58 = (bytes: ReadonlyUint8Array | Uint8Array): Base58EncodedBytes =>
  base58.encode(asUint8Array(bytes)) as Base58EncodedBytes;

export const encodeBase64 = (bytes: ReadonlyUint8Array | Uint8Array): Base64EncodedBytes =>
  base64.encode(asUint8Array(bytes)) as Base64EncodedBytes;

export function encodeAddress(value: string): Uint8Array {
  try {
    const decoded = base58.decode(value);
    if (decoded.length === 32) return decoded;
  } catch {}
  return fail('InvalidSchema', null, 'bad address');
}

export function compareBytes(
  a: Uint8Array,
  aOffset: number,
  b: Uint8Array,
  bOffset: number,
  length: number,
): -1 | 0 | 1 {
  for (let i = 0; i < length; i++) {
    const x = a[aOffset + i]!;
    const y = b[bOffset + i]!;
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}
