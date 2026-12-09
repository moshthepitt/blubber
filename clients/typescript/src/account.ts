import {
  addU32,
  allocBytes,
  asUint8Array,
  checkU32,
  concatBytes,
  encodeBase58,
  encodeBase64,
  fail,
  inRange,
  readInt,
  readU32LE,
  req,
  toHex,
  writeU32LE,
  type Base58EncodedBytes,
  type Base64EncodedBytes,
  type ReadonlyUint8Array,
} from './codec-primitives.js';
import { computeAccountIdentity, encodeWireDescriptor } from './descriptor.js';
import { BlubberError, withErrorPath } from './errors.js';
import {
  DEFAULT_MAX_DEPTH,
  getStructLayout,
  struct,
  type AnySchema,
  type FieldMap,
  type Infer,
  type InferInput,
  type Simplify,
  type StructIn,
  type StructOut,
  type StructSchema,
  type TYPE_BRAND,
} from './schema.js';
import { checkDepth, decodeFixedFields, decodeNode, encodeNode, type DecodeOptions, type EncodeOptions } from './wire.js';

/** Options for defining an on-chain Blubber account schema (`b.account`). */
export interface AccountOptions {
  /** Schema epoch mixed into the layout-bound SHA-256 discriminator (default `0`). */
  readonly epoch?: number;
  /** Explicit 8-byte non-zero discriminator override (`#[blubber::account(discriminator = ...)]`). */
  readonly discriminator?: ReadonlyUint8Array | Uint8Array;
  /** Default maximum container nesting depth for this account (`1..16`, default `8`). */
  readonly maxDepth?: number;
}

/** Options for encoding a complete Blubber account buffer. */
export interface AccountEncodeOptions extends EncodeOptions {
  /** Total account allocation length in bytes (pads trailing spare capacity with zeros). */
  readonly storageLen?: number;
}

/** Options for decoding only the fixed-width prefix (`dataSlice`) of an account. */
export interface FixedPrefixDecodeOptions extends DecodeOptions {
  /**
   * Full on-chain account storage length in bytes (for example `Number(account.space)`).
   * When provided, enforces `usedLen <= storageLen` and populates `storageLen` and `spareLen`.
   */
  readonly storageLen?: number;
}

/** Decoded account payload together with its 12-byte Format 1 header metadata. */
export interface AccountEnvelope<T> {
  readonly data: T;
  readonly discriminator: Uint8Array;
  readonly usedLen: number;
  readonly storageLen: number;
  readonly spareLen: number;
}

/** Decoded fixed-prefix payload together with authenticated header metadata. */
export interface FixedPrefixEnvelope<T> {
  readonly data: T;
  readonly discriminator: Uint8Array;
  readonly usedLen: number;
  readonly storageLen: number | null;
  readonly spareLen: number | null;
}

/** Non-throwing discriminated result returned by `tryDecode` / `tryDecodeEnvelope`. */
export type DecodeResult<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error: BlubberError };

/** Expected Rust contract checked by `AccountSchema.assertContract(...)`. */
export interface ContractExpectation {
  readonly discriminatorHex: string;
  readonly minAccountLen?: number;
}

/** Encoding options for Solana RPC `memcmp` filters. */
export interface MemcmpOptions {
  readonly encoding?: 'base64' | 'base58';
}

/** Solana RPC `dataSlice` descriptor structurally compatible with `@solana/kit`. */
export interface DataSlice {
  readonly offset: number;
  readonly length: number;
}

export type Base64MemcmpFilter = {
  readonly memcmp: {
    readonly offset: bigint;
    readonly bytes: Base64EncodedBytes;
    readonly encoding: 'base64';
  };
};

export type Base58MemcmpFilter = {
  readonly memcmp: {
    readonly offset: bigint;
    readonly bytes: Base58EncodedBytes;
    readonly encoding: 'base58';
  };
};

export type MemcmpFilter = Base64MemcmpFilter | Base58MemcmpFilter;

/** Keys of `F` whose field schemas have a constant wire width (packed in the fixed prefix). */
export type FixedFieldKeys<F extends FieldMap> = {
  [K in keyof F & string]: F[K]['fixedWidth'] extends number ? K : never;
}[keyof F & string];

/** Decoded object type containing only the fixed-width fields of `F`. */
export type FixedFieldsOut<F extends FieldMap> = Simplify<{ readonly [K in FixedFieldKeys<F>]: Infer<F[K]> }>;

/** Encodable input object type containing only the fixed-width fields of `F`. */
export type FixedFieldsIn<F extends FieldMap> = Simplify<{ readonly [K in FixedFieldKeys<F>]: InferInput<F[K]> }>;

/** Decoder structurally compatible with `@solana/codecs-core` `Decoder<TTo>`. */
export interface BlubberDecoder<TTo> {
  readonly decode: (bytes: ReadonlyUint8Array | Uint8Array, offset?: number) => TTo;
  readonly read: (bytes: ReadonlyUint8Array | Uint8Array, offset: number) => [TTo, number];
}

/** Encoder structurally compatible with `@solana/codecs-core` `Encoder<TFrom>`. */
export interface BlubberEncoder<TFrom> {
  readonly encode: (value: TFrom) => ReadonlyUint8Array<ArrayBuffer>;
  readonly write: (value: TFrom, bytes: Uint8Array, offset: number) => number;
  readonly getSizeFromValue: (value: TFrom) => number;
}

/** Bidirectional codec structurally compatible with `@solana/codecs-core` `Codec<TFrom, TTo>`. */
export type BlubberCodec<TFrom, TTo = TFrom> = BlubberDecoder<TTo> & BlubberEncoder<TFrom>;

/** Full account schema handle returned by `b.account(namespace, fields, opts?)`. */
export interface AccountSchema<Namespace extends string = string, F extends FieldMap = FieldMap> {
  readonly [TYPE_BRAND]?: { readonly out: StructOut<F>; readonly in: StructIn<F> };
  readonly namespace: Namespace;
  readonly epoch: number;
  readonly schema: StructSchema<F>;
  /** Fresh 8-byte copy of this account's Format 1 discriminator. */
  readonly discriminator: Uint8Array;
  readonly discriminatorHex: string;
  readonly discriminatorBase58: Base58EncodedBytes;
  readonly discriminatorBase64: Base64EncodedBytes;
  /** Fresh copy of the canonical wire descriptor bytes hashed into automatic discriminators. */
  readonly wireDescriptorBytes: Uint8Array;
  /** Minimum valid account byte length (`12 + schema.minSize`). */
  readonly minAccountLen: number;
  /** Byte length of the 12-byte header plus all contiguous fixed-width fields. */
  readonly fixedPrefixLen: number;
  /** Ready-to-use Solana RPC `dataSlice` (`{ offset: 0, length: fixedPrefixLen }`). */
  readonly fixedPrefixDataSlice: DataSlice;
  readonly decoder: BlubberDecoder<StructOut<F>>;
  readonly encoder: BlubberEncoder<StructIn<F>>;
  readonly codec: BlubberCodec<StructIn<F>, StructOut<F>>;
  /** Decode a full Format 1 account buffer, throwing `BlubberError` on any violation. */
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): StructOut<F>;
  /** Non-throwing variant of `decode`. */
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<StructOut<F>>;
  /** Decode a full Format 1 account buffer and return its data plus header metadata (`usedLen`, `storageLen`, `spareLen`). */
  decodeEnvelope(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): AccountEnvelope<StructOut<F>>;
  /** Non-throwing variant of `decodeEnvelope`. */
  tryDecodeEnvelope(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<AccountEnvelope<StructOut<F>>>;
  /**
   * Decode only the 12-byte header and fixed-width fields from a full account or a `dataSlice` buffer
   * of length `>= fixedPrefixLen`. Pass `{ storageLen: Number(account.space) }` to validate `usedLen <= storageLen`.
   */
  decodeFixedPrefix(bytes: ReadonlyUint8Array | Uint8Array, opts?: FixedPrefixDecodeOptions): FixedPrefixEnvelope<FixedFieldsOut<F>>;
  /** Encode a value into a full Format 1 account buffer (12-byte header + body + optional trailing spare bytes). */
  encode(value: StructIn<F>, opts?: AccountEncodeOptions): Uint8Array<ArrayBuffer>;
  /** Assert that this TS schema's discriminator and optional `minAccountLen` match Rust's contract. */
  assertContract(expected: ContractExpectation): this;
  /** Return the exact byte offset of a fixed-width field within the account buffer (including the 12-byte header). */
  fieldOffset<K extends FixedFieldKeys<F>>(field: K): number;
  /** Build a Solana RPC `memcmp` filter for the account discriminator or a single fixed-width field. */
  memcmp(opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp(opts: { readonly encoding: 'base58' }): Base58MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts?: { readonly encoding?: 'base64' }): Base64MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(field: K, value: InferInput<F[K]>, opts: { readonly encoding: 'base58' }): Base58MemcmpFilter;
  memcmp<K extends FixedFieldKeys<F>>(fieldOrOpts?: K | MemcmpOptions, value?: InferInput<F[K]>, opts?: MemcmpOptions): MemcmpFilter;
  /**
   * Build the discriminator filter plus coalesced `memcmp` filters for any subset of fixed-width fields.
   * Contiguous fixed fields are merged into a single filter (up to 128 bytes) to respect Solana's 4-filter RPC limit.
   */
  memcmpFilters(where?: Partial<FixedFieldsIn<F>>, opts?: { readonly encoding?: 'base64' }): readonly Base64MemcmpFilter[];
  memcmpFilters(where: Partial<FixedFieldsIn<F>> | undefined, opts: { readonly encoding: 'base58' }): readonly Base58MemcmpFilter[];
  memcmpFilters(where?: Partial<FixedFieldsIn<F>>, opts?: MemcmpOptions): readonly MemcmpFilter[];
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type AnyAccountSchema = AccountSchema<string, any>;

/** Discriminated union returned when decoding through an `AccountRegistry`. */
export type RegistryDecoded<A extends AnyAccountSchema> = A extends AccountSchema<infer NS, infer F>
  ? Simplify<{
      readonly namespace: NS;
      readonly data: StructOut<F>;
      readonly discriminator: Uint8Array;
      readonly usedLen: number;
      readonly storageLen: number;
      readonly spareLen: number;
    }>
  : never;

/** Multi-account discriminator dispatch table returned by `b.registry([...])`. */
export interface AccountRegistry<A extends readonly AnyAccountSchema[]> {
  readonly accounts: A;
  identify(bytes: ReadonlyUint8Array | Uint8Array): A[number]['namespace'] | null;
  decode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): RegistryDecoded<A[number]>;
  tryDecode(bytes: ReadonlyUint8Array | Uint8Array, opts?: DecodeOptions): DecodeResult<RegistryDecoded<A[number]>>;
}

const discKey = (bytes: Uint8Array): bigint => readInt(bytes, 0, 8, false) as bigint;

const tryWrap = <T>(fn: () => T): DecodeResult<T> => {
  try {
    return { ok: true, value: fn() };
  } catch (error) {
    if (error instanceof BlubberError) return { ok: false, error };
    throw error;
  }
};

/** Define a Format 1 Blubber account schema (`12-byte header + packed struct body`). */
export function account<Namespace extends string, F extends FieldMap>(
  namespace: Namespace,
  fields: F,
  opts?: AccountOptions,
): AccountSchema<Namespace, F> {
  const epoch = opts?.epoch ?? 0;
  const defaultDepth = checkDepth(opts?.maxDepth ?? DEFAULT_MAX_DEPTH);
  const root = struct(fields);
  const [fixedFields, , fixedBytes] = getStructLayout(root);
  const descriptorBytes = encodeWireDescriptor(root);
  const disc =
    opts?.discriminator !== undefined
      ? asUint8Array(opts.discriminator).slice()
      : computeAccountIdentity(namespace, epoch, descriptorBytes);
  req(disc.length === 8 && disc.some(Boolean));
  const minLen = addU32(12, root.minSize);
  const fixedPrefixLen = addU32(12, fixedBytes);
  const discHex = toHex(disc);
  const key = discKey(disc);

  const parse = (
    input: ReadonlyUint8Array | Uint8Array,
    decodeOpts: FixedPrefixDecodeOptions | undefined,
    fixedOnly: boolean,
  ): AccountEnvelope<StructOut<F>> | FixedPrefixEnvelope<FixedFieldsOut<F>> => {
    const md = checkDepth(decodeOpts?.maxDepth ?? defaultDepth);
    const bytes = asUint8Array(input);
    const storageLen = !fixedOnly
      ? bytes.length
      : decodeOpts?.storageLen === undefined
        ? null
        : checkU32(decodeOpts.storageLen);
    req(storageLen === null || storageLen >= bytes.length, 'InvalidBoundary');
    req(bytes.length >= 12, 'Truncated', 0);
    req(discKey(bytes) === key, 'Discriminator', 0, `expected ${discHex}`);
    const usedLen = readU32LE(bytes, 8);
    req(usedLen >= minLen && (storageLen === null || usedLen <= storageLen), 'UsedLength', 8, `${usedLen} not in [${minLen}..${storageLen ?? ''}]`);
    const data = fixedOnly
      ? (req(bytes.length >= fixedPrefixLen, 'Truncated', 12), decodeFixedFields(fixedFields, bytes.subarray(12), 12, md - 1))
      : decodeNode(root, bytes.subarray(12, usedLen), 12, md);
    return {
      data: data as StructOut<F>,
      discriminator: disc.slice(),
      usedLen,
      storageLen: storageLen as number,
      spareLen: (storageLen === null ? null : storageLen - usedLen) as number,
    };
  };

  const decodeEnvelope = (input: ReadonlyUint8Array | Uint8Array, decodeOpts?: DecodeOptions): AccountEnvelope<StructOut<F>> =>
    parse(input, decodeOpts, false) as AccountEnvelope<StructOut<F>>;

  const decode = (input: ReadonlyUint8Array | Uint8Array, decodeOpts?: DecodeOptions): StructOut<F> =>
    decodeEnvelope(input, decodeOpts).data;

  const decodeFixedPrefix = (
    input: ReadonlyUint8Array | Uint8Array,
    decodeOpts?: FixedPrefixDecodeOptions,
  ): FixedPrefixEnvelope<FixedFieldsOut<F>> =>
    parse(input, decodeOpts, true) as FixedPrefixEnvelope<FixedFieldsOut<F>>;

  const encode = (value: StructIn<F>, encodeOpts?: AccountEncodeOptions): Uint8Array<ArrayBuffer> => {
    const body = encodeNode(root, value, checkDepth(encodeOpts?.maxDepth ?? defaultDepth), !!encodeOpts?.strictKeyOrder);
    const usedLen = addU32(12, body.length);
    const storageLen = checkU32(encodeOpts?.storageLen ?? usedLen);
    req(storageLen >= usedLen, 'Capacity');
    const out = allocBytes(storageLen);
    out.set(disc, 0);
    writeU32LE(out, 8, usedLen);
    out.set(body, 12);
    return out;
  };

  const lookupFixedField = (field: string): readonly [AnySchema, number] => {
    const hit = fixedFields.find(([n]) => n === field);
    return hit
      ? [hit[1], 12 + hit[2]]
      : fail('InvalidSchema', null, `not fixed: ${field} (${fixedFields.map(([n]) => n).join(', ')})`);
  };

  const fieldOffset = <K extends FixedFieldKeys<F>>(field: K): number => lookupFixedField(field)[1];

  const makeFilter = (offset: number, bytes: Uint8Array, encoding: 'base64' | 'base58'): MemcmpFilter =>
    ({
      memcmp: {
        offset: BigInt(offset),
        bytes: encoding === 'base58' ? encodeBase58(bytes) : encodeBase64(bytes),
        encoding,
      },
    }) as MemcmpFilter;

  const encodeFixedField = (field: string, value: unknown): readonly [number, Uint8Array] => {
    const [fieldSchema, offset] = lookupFixedField(field);
    return [offset, withErrorPath(() => encodeNode(fieldSchema, value, defaultDepth, false), field)];
  };

  const memcmp = ((fieldOrOpts?: string | MemcmpOptions, value?: unknown, filterOpts?: MemcmpOptions): MemcmpFilter => {
    const isField = typeof fieldOrOpts === 'string';
    const [offset, bytes] = isField ? encodeFixedField(fieldOrOpts, value) : ([0, disc] as const);
    return makeFilter(offset, bytes, (isField ? filterOpts : fieldOrOpts)?.encoding ?? 'base64');
  }) as AccountSchema<Namespace, F>['memcmp'];

  const memcmpFilters = ((where?: Partial<FixedFieldsIn<F>>, filterOpts?: MemcmpOptions): readonly MemcmpFilter[] => {
    const enc = filterOpts?.encoding ?? 'base64';
    const out: MemcmpFilter[] = [makeFilter(0, disc, enc)];
    if (!where) return out;
    const spans: (readonly [number, Uint8Array])[] = [];
    for (const [k, v] of Object.entries(where)) if (v !== undefined) spans.push(encodeFixedField(k, v));
    spans.sort((a, b) => a[0] - b[0]);
    for (let i = 0; i < spans.length; ) {
      let [start, cur] = spans[i++]!;
      while (i < spans.length && spans[i]![0] === start + cur.length && cur.length + spans[i]![1].length <= 128) {
        cur = concatBytes([cur, spans[i++]![1]]);
      }
      out.push(makeFilter(start, cur, enc));
    }
    return out;
  }) as AccountSchema<Namespace, F>['memcmpFilters'];

  const codec: BlubberCodec<StructIn<F>, StructOut<F>> = {
    decode: (bytes, offset = 0) => codec.read(bytes, offset)[0],
    read: (bytes, offset) => {
      const raw = asUint8Array(bytes);
      req(inRange(offset, 0, raw.length), 'InvalidBoundary', offset);
      return [decode(offset ? raw.subarray(offset) : raw), raw.length];
    },
    encode,
    write: (value, bytes, offset) => {
      const encoded = encode(value);
      req(inRange(offset, 0, bytes.length - encoded.length), 'Capacity', offset);
      bytes.set(encoded, offset);
      return offset + encoded.length;
    },
    getSizeFromValue: (value) => encode(value).length,
  };

  const api: AccountSchema<Namespace, F> = {
    namespace,
    epoch,
    schema: root,
    get discriminator() {
      return disc.slice();
    },
    discriminatorHex: discHex,
    discriminatorBase58: encodeBase58(disc),
    discriminatorBase64: encodeBase64(disc),
    get wireDescriptorBytes() {
      return descriptorBytes.slice();
    },
    minAccountLen: minLen,
    fixedPrefixLen,
    fixedPrefixDataSlice: { offset: 0, length: fixedPrefixLen },
    decoder: codec,
    encoder: codec,
    codec,
    decode,
    tryDecode: (bytes, decodeOpts) => tryWrap(() => decode(bytes, decodeOpts)),
    decodeEnvelope,
    tryDecodeEnvelope: (bytes, decodeOpts) => tryWrap(() => decodeEnvelope(bytes, decodeOpts)),
    decodeFixedPrefix,
    encode,
    assertContract: (expected) => {
      const h = expected.discriminatorHex.toLowerCase();
      const diffs = [
        h !== discHex && `discriminatorHex ${h}!=${discHex}`,
        expected.minAccountLen !== undefined &&
          expected.minAccountLen !== minLen &&
          `minAccountLen ${expected.minAccountLen}!=${minLen}`,
      ].filter(Boolean);
      req(!diffs.length, 'InvalidSchema', null, `${namespace}: ${diffs.join('; ')}`);
      return api;
    },
    fieldOffset,
    memcmp,
    memcmpFilters,
  };
  return api;
}

/** Build a multi-account discriminator dispatch registry (`b.registry([AccountA, AccountB])`). */
export function registry<const A extends readonly AnyAccountSchema[]>(accounts: A): AccountRegistry<A> {
  const byDisc = new Map<bigint, AnyAccountSchema>();
  for (const acct of accounts) {
    const key = discKey(acct.discriminator);
    req(!byDisc.has(key));
    byDisc.set(key, acct);
  }
  const find = (bytes: Uint8Array): AnyAccountSchema | undefined =>
    bytes.length < 8 ? undefined : byDisc.get(discKey(bytes));
  const decode = (input: ReadonlyUint8Array | Uint8Array, decodeOpts?: DecodeOptions): RegistryDecoded<A[number]> => {
    const bytes = asUint8Array(input);
    req(bytes.length >= 8, 'Truncated', 0);
    const acct = find(bytes);
    return acct
      ? ({ namespace: acct.namespace, ...acct.decodeEnvelope(bytes, decodeOpts) } as RegistryDecoded<A[number]>)
      : fail('Discriminator', 0, `unknown ${toHex(bytes.subarray(0, 8))}`);
  };
  return {
    accounts,
    identify: (input) => (find(asUint8Array(input))?.namespace ?? null) as A[number]['namespace'] | null,
    decode,
    tryDecode: (input, decodeOpts) => tryWrap(() => decode(input, decodeOpts)),
  };
}
