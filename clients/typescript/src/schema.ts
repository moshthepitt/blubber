import { addU32, inRange, req, checkU32, type Address, type ReadonlyUint8Array } from './codec-primitives.js';
import type { CodecIdentity, KeyDomainName } from './descriptor.js';
import { mapGet, mapHas } from './wire.js';

/** Default maximum nesting depth matching `blubber-core` without `max-depth-16`. */
export const DEFAULT_MAX_DEPTH = 8;
/** Maximum supported nesting depth matching `blubber`'s `max-depth-16` feature. */
export const MAX_DEPTH = 16;

export declare const TYPE_BRAND: unique symbol;

/** Flattens a mapped object type one level for clean IDE hover tooltips. */
export type Simplify<T> = { [K in keyof T]: T[K] } & {};

/** Explicit Rust-style option representation compatible with `@solana/options` (`@solana/kit`). */
export type TaggedOption<T> =
  | { readonly __option: 'None' }
  | { readonly __option: 'Some'; readonly value: T };

/** Construct a `TaggedOption` `None` value. */
export const none = <T = never>(): TaggedOption<T> => ({ __option: 'None' });
/** Construct a `TaggedOption` `Some(value)`. */
export const some = <T>(value: T): TaggedOption<T> => ({ __option: 'Some', value });
/** Type guard narrowing a `TaggedOption<T>` to its `Some` variant. */
export const isSome = <T>(option: TaggedOption<T>): option is { readonly __option: 'Some'; readonly value: T } =>
  option.__option === 'Some';
/** Type guard narrowing a `TaggedOption<T>` to its `None` variant. */
export const isNone = <T>(option: TaggedOption<T>): option is { readonly __option: 'None' } => !isSome(option);
/** Unwrap a `TaggedOption<T>` to `T | null`. */
export const unwrapOption = <T>(option: TaggedOption<T>): T | null => (isSome(option) ? option.value : null);

/** Internal precomputed struct field layout tuple `[fixedFields, varFields, fixedBytes]`. */
export type StructLayout = readonly [
  readonly (readonly [string, AnySchema, number])[],
  readonly (readonly [string, AnySchema])[],
  number,
];

const META = Symbol();

export type EnumLookup = readonly [readonly (ResolvedVariantDef | undefined)[], ReadonlyMap<string, ResolvedVariantDef>];

export const getMeta = <T>(schema: StructSchema | EnumSchema): T =>
  (schema as unknown as Record<symbol, T>)[META]!;

export interface SchemaBase<TOut, TIn = TOut> {
  readonly [TYPE_BRAND]?: { readonly out: TOut; readonly in: TIn };
  readonly fixedWidth: number | null;
  readonly minSize: number;
  readonly depth: number;
}

export interface KeySchemaBase<TOut, TIn = TOut> extends SchemaBase<TOut, TIn> {
  readonly fixedWidth: number;
  readonly domain: KeyDomainName;
  readonly width: number;
}

export interface UnsignedSchema<T extends number | bigint, W extends 1 | 2 | 4 | 8 | 16 = 1 | 2 | 4 | 8 | 16>
  extends KeySchemaBase<T, T> {
  readonly kind: 'unsigned';
  readonly width: W;
}

export interface SignedSchema<T extends number | bigint, W extends 1 | 2 | 4 | 8 | 16 = 1 | 2 | 4 | 8 | 16>
  extends KeySchemaBase<T, T> {
  readonly kind: 'signed';
  readonly width: W;
}

export interface BoolSchema extends KeySchemaBase<boolean> {
  readonly kind: 'bool';
  readonly width: 1;
}

export interface F32Schema extends SchemaBase<number> {
  readonly kind: 'f32';
  readonly fixedWidth: 4;
}

export interface F64Schema extends SchemaBase<number> {
  readonly kind: 'f64';
  readonly fixedWidth: 8;
}

export interface AddressSchema extends KeySchemaBase<Address, string> {
  readonly kind: 'address';
  readonly fixedWidth: 32;
  readonly width: 32;
}

export interface BytesSchema extends KeySchemaBase<Uint8Array, ReadonlyUint8Array | Uint8Array> {
  readonly kind: 'raw';
  readonly width: number;
}

export interface StrSchema extends SchemaBase<string> {
  readonly kind: 'str';
  readonly fixedWidth: null;
}

export interface ByteListSchema extends SchemaBase<Uint8Array, ReadonlyUint8Array | Uint8Array> {
  readonly kind: 'byteList';
  readonly fixedWidth: null;
}

export interface ListSchema<T extends AnySchema> extends SchemaBase<readonly Infer<T>[], readonly InferInput<T>[]> {
  readonly kind: 'list';
  readonly fixedWidth: null;
  readonly child: T;
}

/** Key schemas whose decoded JavaScript values compare by value in a JS `Map` (excludes `Uint8Array`). */
export type PrimitiveKeySchema =
  | UnsignedSchema<number>
  | UnsignedSchema<bigint>
  | SignedSchema<number>
  | SignedSchema<bigint>
  | BoolSchema
  | AddressSchema;

/** Decoded representation for `b.map`: sorted entry pairs (`'entries'`) or a `ReadonlyMap` (`'map'`). */
export type MapMode = 'entries' | 'map';

export interface MapOptions<K extends AnyKeySchema, Mode extends MapMode = 'entries'> {
  readonly keyCodec?: CodecIdentity;
  /** Decode primitive-key maps directly into a `ReadonlyMap` (`'map'`) or sorted `[K, V][]` (`'entries'`). */
  readonly as?: K extends PrimitiveKeySchema ? Mode : 'entries';
}

export interface MapSchema<
  K extends AnyKeySchema,
  V extends AnySchema,
  Mode extends MapMode = 'entries',
> extends SchemaBase<
  Mode extends 'map' ? ReadonlyMap<Infer<K>, Infer<V>> : readonly (readonly [Infer<K>, Infer<V>])[],
  Iterable<readonly [InferInput<K>, InferInput<V>]>
> {
  readonly kind: 'map';
  readonly fixedWidth: null;
  readonly key: K;
  readonly value: V;
  readonly as: Mode;
  readonly keyCodec?: CodecIdentity;
  /** Look up `key` in sorted decoded entries in `O(log n)` time without repeating the key schema. */
  get(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): Infer<V> | undefined;
  /** Check whether `key` exists in sorted decoded entries in `O(log n)` time. */
  has(entries: readonly (readonly [Infer<K>, Infer<V>])[], key: InferInput<K>): boolean;
}

export interface OptionSchema<T extends AnySchema, Tagged extends boolean = false>
  extends SchemaBase<
    Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null,
    Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null
  > {
  readonly kind: 'option';
  readonly fixedWidth: null;
  readonly child: T;
  readonly tagged: Tagged;
}

export interface FixedOptionSchema<T extends AnySchema, Tagged extends boolean = false>
  extends SchemaBase<
    Tagged extends true ? TaggedOption<Infer<T>> : Infer<T> | null,
    Tagged extends true ? TaggedOption<InferInput<T>> : InferInput<T> | null
  > {
  readonly kind: 'fixedOption';
  readonly fixedWidth: number;
  readonly child: T;
  readonly tagged: Tagged;
}

export type FieldMap = Readonly<Record<string, AnySchema>>;
export type FixedFieldMap = Readonly<Record<string, AnyFixedSchema>>;
export type StructOut<F extends FieldMap> = Simplify<{ readonly [K in keyof F]: Infer<F[K]> }>;
export type StructIn<F extends FieldMap> = Simplify<{ readonly [K in keyof F]: InferInput<F[K]> }>;
export type AllFixed<F extends FieldMap> = {
  [K in keyof F]: F[K]['fixedWidth'] extends number ? true : false;
}[keyof F] extends true
  ? true
  : false;

export interface StructSchema<F extends FieldMap = FieldMap, Fixed extends boolean = boolean>
  extends SchemaBase<StructOut<F>, StructIn<F>> {
  readonly kind: 'struct';
  readonly fixedWidth: Fixed extends true ? number : number | null;
  readonly fields: F;
}

export interface VariantDef<N extends string, TOut, TIn, TSchema = unknown> {
  readonly [TYPE_BRAND]?: { readonly out: TOut; readonly in: TIn; readonly variant: TSchema };
  readonly name: N;
  readonly tag?: number;
  readonly payload?: AnySchema;
  readonly key?: string;
}

export interface ResolvedVariantDef<N extends string = string, TOut = unknown, TIn = unknown>
  extends VariantDef<N, TOut, TIn> {
  readonly tag: number;
}

export type UnitVariant<N extends string> = VariantDef<N, { readonly __kind: N }, { readonly __kind: N }, null>;
export type TupleVariant<N extends string, P extends AnySchema> = VariantDef<
  N,
  { readonly __kind: N; readonly value: Infer<P> },
  { readonly __kind: N; readonly value: InferInput<P> },
  readonly ['value', P]
>;
export type NamedVariant<N extends string, F extends FieldMap> = VariantDef<
  N,
  Simplify<{ readonly __kind: N } & StructOut<F>>,
  Simplify<{ readonly __kind: N } & StructIn<F>>,
  F
>;
export type AnyVariant = VariantDef<string, unknown, unknown, unknown>;
export type VariantOut<V> = V extends { readonly [TYPE_BRAND]?: { readonly out: infer O } } ? O : never;
export type VariantIn<V> = V extends { readonly [TYPE_BRAND]?: { readonly in: infer I } } ? I : never;

export interface EnumSchema<V extends readonly AnyVariant[] = readonly AnyVariant[], Fixed extends boolean = boolean> {
  readonly [TYPE_BRAND]?: { readonly out: VariantOut<V[number]>; readonly in: VariantIn<V[number]>; readonly variants: V };
  readonly kind: 'enum';
  readonly fixedWidth: Fixed extends true ? number : null;
  readonly minSize: number;
  readonly depth: number;
  readonly rule: 1 | 2 | 3;
  readonly variants: readonly ResolvedVariantDef[];
}

export interface CustomSchema<W extends AnySchema, Fixed extends number | null = W['fixedWidth']>
  extends SchemaBase<Infer<W>, InferInput<W>> {
  readonly kind: 'custom';
  readonly fixedWidth: Fixed;
  readonly codec: CodecIdentity;
  readonly wire: W;
}

export type AnyKeySchema =
  | UnsignedSchema<number>
  | UnsignedSchema<bigint>
  | SignedSchema<number>
  | SignedSchema<bigint>
  | BoolSchema
  | AddressSchema
  | BytesSchema;

export type AnySchema =
  | AnyKeySchema
  | F32Schema
  | F64Schema
  | StrSchema
  | ByteListSchema
  | ListSchema<AnySchema>
  | MapSchema<AnyKeySchema, AnySchema, MapMode>
  | OptionSchema<AnySchema, boolean>
  | FixedOptionSchema<AnySchema, boolean>
  | StructSchema<FieldMap>
  | EnumSchema<readonly AnyVariant[]>
  | CustomSchema<AnySchema, number | null>;

/** Any schema whose encoded byte width is constant (allowed in `b.fixedStruct` and `b.fixedOption`). */
export type AnyFixedSchema = AnySchema & { readonly fixedWidth: number };

export type Schema<TOut = unknown, TIn = TOut> = SchemaBase<TOut, TIn>;

/** Infer the decoded TypeScript output type of a Blubber schema or account schema. */
export type Infer<S> = S extends { readonly [TYPE_BRAND]?: { readonly out: infer O } } ? O : never;
/** Infer the accepted TypeScript input type for encoding a Blubber schema or account schema. */
export type InferInput<S> = S extends { readonly [TYPE_BRAND]?: { readonly in: infer I } } ? I : never;

export interface OptionFn {
  <T extends AnySchema>(child: T, opts?: { readonly tagged?: false }): OptionSchema<T, false>;
  <T extends AnySchema>(child: T, opts: { readonly tagged: true }): OptionSchema<T, true>;
}

export interface FixedOptionFn {
  <T extends AnyFixedSchema>(child: T, opts?: { readonly tagged?: false }): FixedOptionSchema<T, false>;
  <T extends AnyFixedSchema>(child: T, opts: { readonly tagged: true }): FixedOptionSchema<T, true>;
}

export interface MapFn {
  <K extends AnyKeySchema, V extends AnySchema>(
    key: K,
    value: V,
    opts?: { readonly keyCodec?: CodecIdentity; readonly as?: 'entries' },
  ): MapSchema<K, V, 'entries'>;
  <K extends PrimitiveKeySchema, V extends AnySchema>(
    key: K,
    value: V,
    opts: { readonly keyCodec?: CodecIdentity; readonly as: 'map' },
  ): MapSchema<K, V, 'map'>;
}

export interface TupleVariantFn {
  <N extends string, P extends AnySchema>(name: N, payload: P): TupleVariant<N, P>;
  <N extends string, P extends AnySchema>(name: N, tag: number, payload: P): TupleVariant<N, P>;
}

export interface NamedVariantFn {
  <N extends string, F extends FieldMap>(name: N, fields: F): NamedVariant<N, F>;
  <N extends string, F extends FieldMap>(name: N, tag: number, fields: F): NamedVariant<N, F>;
}

function makeNode<S>(kind: string, fixedWidth: number | null, minSize: number, depth: number, extra?: object): S {
  req(depth <= MAX_DEPTH);
  return { kind, fixedWidth, minSize, depth, ...extra } as S;
}

function makeLeaf<S>(kind: string, fixedWidth: number | null, extra?: object): () => S {
  const schema = makeNode<S>(kind, fixedWidth, fixedWidth ?? 0, 1, extra);
  return () => schema;
}

const makeInt = <K extends 'unsigned' | 'signed', T extends number | bigint, W extends 1 | 2 | 4 | 8 | 16>(
  width: W,
  signed?: 1,
) => {
  const kind = (signed ? 'signed' : 'unsigned') as K;
  return makeLeaf<K extends 'unsigned' ? UnsignedSchema<T, W> : SignedSchema<T, W>>(kind, width, { width, domain: kind });
};

function makeOption<S>(fixed: boolean, child: AnySchema, tagged: boolean): S {
  req((!fixed || child.fixedWidth !== null) && (tagged || (child.kind !== 'option' && child.kind !== 'fixedOption') || child.tagged));
  const w = fixed ? addU32(1, child.fixedWidth!) : null;
  return makeNode(fixed ? 'fixedOption' : 'option', w, w ?? 1, child.depth + 1, { child, tagged });
}

/** Define a Blubber struct schema. Fields are stored with fixed-width fields packed first, then variable fields. */
export function struct<F extends FieldMap>(fields: F): StructSchema<F, AllFixed<F>> {
  const entries = Object.entries(fields);
  req(inRange(entries.length, 1, 0xffff) && !Object.hasOwn(fields, '__proto__'));
  const fixedFields: [string, AnySchema, number][] = [];
  const varFields: [string, AnySchema][] = [];
  let fixedBytes = 0;
  let varMin = 0;
  let maxDepth = 0;
  for (const [name, fieldSchema] of entries) {
    maxDepth = Math.max(maxDepth, fieldSchema.depth);
    if (fieldSchema.fixedWidth !== null) {
      fixedFields.push([name, fieldSchema, fixedBytes]);
      fixedBytes = addU32(fixedBytes, fieldSchema.fixedWidth);
    } else {
      varFields.push([name, fieldSchema]);
      varMin = addU32(varMin, fieldSchema.minSize);
    }
  }
  const varCount = varFields.length;
  const minSize = addU32(addU32(fixedBytes, varCount > 1 ? (varCount - 1) * 4 : 0), varMin);
  const schema = makeNode<StructSchema<F, AllFixed<F>>>('struct', varCount > 0 ? null : fixedBytes, minSize, maxDepth + 1, {
    fields,
  });
  (schema as unknown as Record<symbol, StructLayout>)[META] = [fixedFields, varFields, fixedBytes];
  return schema;
}

function buildEnum<const V extends readonly AnyVariant[], Fixed extends boolean>(
  variants: V,
  fixed: Fixed,
  padded: boolean,
): EnumSchema<V, Fixed> {
  req(inRange(variants.length, 1, 256));
  let nextTag = 0;
  const sorted: ResolvedVariantDef[] = variants
    .map((variant) => {
      const tag = variant.tag ?? nextTag;
      req(inRange(tag, 0, 255));
      nextTag = tag + 1;
      return { ...variant, tag };
    })
    .sort((a, b) => a.tag - b.tag);
  const byTag: ResolvedVariantDef[] = [];
  const byName = new Map<string, ResolvedVariantDef>();
  let maxDepth = 0;
  let minSize = Infinity;
  let minWidth = Infinity;
  let maxWidth = -1;
  for (const variant of sorted) {
    req(!byTag[variant.tag] && !byName.has(variant.name));
    byTag[variant.tag] = variant;
    byName.set(variant.name, variant);
    const payload = variant.payload;
    const pw = payload ? payload.fixedWidth : 0;
    if (payload) maxDepth = Math.max(maxDepth, payload.depth);
    minSize = Math.min(minSize, payload ? addU32(1, payload.minSize) : 1);
    if (fixed) {
      req(pw !== null && (!payload || pw > 0));
      minWidth = Math.min(minWidth, pw);
      maxWidth = Math.max(maxWidth, pw);
    }
  }
  const total = fixed ? addU32(1, maxWidth) : null;
  if (fixed) req(total! <= 128 && (minWidth < maxWidth) === padded);
  const built = makeNode<EnumSchema<V, Fixed>>('enum', total, total ?? minSize, maxDepth + 1, {
    rule: fixed ? (padded ? 3 : 2) : 1,
    variants: sorted,
  });
  (built as unknown as Record<symbol, EnumLookup>)[META] = [byTag, byName];
  return built;
}

const splitTag = <T>(tagOrPayload: number | T, maybePayload?: T): readonly [number | undefined, T] => {
  const hasTag = typeof tagOrPayload === 'number';
  const payload = (hasTag ? maybePayload : tagOrPayload) as T;
  req((hasTag || maybePayload === undefined) && payload !== null && typeof payload === 'object');
  return [hasTag ? tagOrPayload : undefined, payload];
};

/** Convert primitive-key sorted map entries into a `ReadonlyMap` (compile-time rejects `Uint8Array` keys). */
export const mapToJsMap = <K extends string | number | bigint | boolean, V>(
  entries: readonly (readonly [K, V])[],
): ReadonlyMap<K, V> => new Map(entries);

const U8 = /* @__PURE__ */ makeInt<'unsigned', number, 1>(1);

/** Core Blubber schema builder functions (re-exported on `b`). */
export const schemaBuilders = {
  /** Unsigned 8-bit integer (`number`). */
  u8: U8,
  /** Unsigned 16-bit integer (`number`). */
  u16: /* @__PURE__ */ makeInt<'unsigned', number, 2>(2),
  /** Unsigned 32-bit integer (`number`). */
  u32: /* @__PURE__ */ makeInt<'unsigned', number, 4>(4),
  /** Unsigned 64-bit integer (`bigint`). */
  u64: /* @__PURE__ */ makeInt<'unsigned', bigint, 8>(8),
  /** Unsigned 128-bit integer (`bigint`). */
  u128: /* @__PURE__ */ makeInt<'unsigned', bigint, 16>(16),
  /** Signed 8-bit integer (`number`). */
  i8: /* @__PURE__ */ makeInt<'signed', number, 1>(1, 1),
  /** Signed 16-bit integer (`number`). */
  i16: /* @__PURE__ */ makeInt<'signed', number, 2>(2, 1),
  /** Signed 32-bit integer (`number`). */
  i32: /* @__PURE__ */ makeInt<'signed', number, 4>(4, 1),
  /** Signed 64-bit integer (`bigint`). */
  i64: /* @__PURE__ */ makeInt<'signed', bigint, 8>(8, 1),
  /** Signed 128-bit integer (`bigint`). */
  i128: /* @__PURE__ */ makeInt<'signed', bigint, 16>(16, 1),
  /** Strict boolean (`0` or `1` on wire). */
  bool: /* @__PURE__ */ makeLeaf<BoolSchema>('bool', 1, { width: 1, domain: 'bool' }),
  /** IEEE-754 32-bit float with canonical quiet NaN (`0x7fc00000`). */
  f32: /* @__PURE__ */ makeLeaf<F32Schema>('f32', 4),
  /** IEEE-754 64-bit float with canonical quiet NaN (`0x7ff8000000000000`). */
  f64: /* @__PURE__ */ makeLeaf<F64Schema>('f64', 8),
  /** 32-byte Solana `Address` encoded as base58 (`string`). */
  address: /* @__PURE__ */ makeLeaf<AddressSchema>('address', 32, { width: 32, domain: 'raw' }),
  /** Variable-length UTF-8 string (`Str`). */
  str: /* @__PURE__ */ makeLeaf<StrSchema>('str', null),
  /** Variable-length byte list (`List<u8>`) decoded as an isolated `Uint8Array` copy. */
  byteList: /* @__PURE__ */ makeLeaf<ByteListSchema>('byteList', null, { minSize: 4, depth: 2 }),
  /** Fixed-length `[u8; width]` byte array decoded as an isolated `Uint8Array` copy. */
  bytes: (width: number): BytesSchema => (
    req(width > 0 && checkU32(width)),
    makeNode('raw', width, width, 1, { width, domain: 'raw' })
  ),
  /** Variable-length ordered list (`List<T>`). */
  list: <T extends AnySchema>(child: T): ListSchema<T> => makeNode('list', null, 4, child.depth + 1, { child }),
  /**
   * Sorted map (`Map<K, V>`). Decodes to sorted `readonly [K, V][]` by default, or pass `{ as: 'map' }`
   * on primitive keys (`Address`, integers, `bool`) to decode directly to a `ReadonlyMap<K, V>`.
   */
  map: ((key: AnyKeySchema, value: AnySchema, opts?: MapOptions<AnyKeySchema, MapMode>) => {
    req(key.domain && key.fixedWidth > 0);
    const mode: MapMode = opts?.as ?? 'entries';
    if (mode === 'map') req(key.kind !== 'raw', 'InvalidSchema', null, 'primitive key only');
    return makeNode('map', null, 4, value.depth + 1, {
      key,
      value,
      as: mode,
      keyCodec: opts?.keyCodec,
      get: (entries: readonly (readonly [unknown, unknown])[], k: unknown) => mapGet(entries as never, k as never, key),
      has: (entries: readonly (readonly [unknown, unknown])[], k: unknown) => mapHas(entries as never, k as never, key),
    });
  }) as MapFn,
  /** Variable-width `Option<T>` (`T | null` by default, or `TaggedOption<T>` with `{ tagged: true }`). */
  option: ((child: AnySchema, opts?: { readonly tagged?: boolean }) =>
    makeOption(false, child, !!opts?.tagged)) as OptionFn,
  /** Variable-width `Option<T>` decoded as `TaggedOption<T>` (required when nesting `Option<Option<T>>`). */
  taggedOption: <T extends AnySchema>(child: T): OptionSchema<T, true> => makeOption(false, child, true),
  /** Fixed-width `FixedOption<T>` (zero-padded when `None`; rejects nonzero padding with `InvalidPadding`). */
  fixedOption: ((child: AnyFixedSchema, opts?: { readonly tagged?: boolean }) =>
    makeOption(true, child, !!opts?.tagged)) as FixedOptionFn,
  /** Struct schema (`#[blubber::schema]`). */
  struct,
  /** Fixed-width struct schema (`#[derive(Fixed)]`), compile-time rejecting variable-width fields. */
  fixedStruct: <F extends FixedFieldMap>(fields: F): StructSchema<F, true> => {
    const built = struct(fields);
    req(built.fixedWidth !== null);
    return built as StructSchema<F, true>;
  },
  /** Variable-width tagged enum (`#[blubber::schema]` `#[repr(u8)]`). */
  enum: <const V extends readonly AnyVariant[]>(variants: V): EnumSchema<V, false> => buildEnum(variants, false, false),
  /** Fixed-width tagged enum (`#[derive(Fixed)]` `#[repr(u8)]`; pass `{ padded: true }` for `#[blubber(padded)]`). */
  fixedEnum: <const V extends readonly AnyVariant[]>(
    variants: V,
    opts?: { readonly padded?: boolean },
  ): EnumSchema<V, true> => buildEnum(variants, true, !!opts?.padded),
  /** Unit enum variant (`{ __kind: name }`). Omit `tag` for sequential Rust discriminant numbering. */
  unit: <N extends string>(name: N, tag?: number): UnitVariant<N> => ({ name, tag }) as UnitVariant<N>,
  /** Single-field tuple enum variant (`{ __kind: name, value }`). Omit `tag` for sequential numbering. */
  tuple: ((name: string, tagOrPayload: number | AnySchema, maybePayload?: AnySchema) => {
    const [tag, payload] = splitTag(tagOrPayload, maybePayload);
    return { name, tag, payload, key: 'value' };
  }) as TupleVariantFn,
  /** Named-field struct enum variant (`{ __kind: name, ...fields }`). Omit `tag` for sequential numbering. */
  variant: ((name: string, tagOrFields: number | FieldMap, maybeFields?: FieldMap) => {
    const [tag, fields] = splitTag(tagOrFields, maybeFields);
    const entries = Object.entries(fields);
    req(entries.length > 0 && !Object.hasOwn(fields, '__kind') && !Object.hasOwn(fields, '__proto__'));
    return {
      name,
      tag,
      payload: entries.length === 1 ? entries[0]![1] : struct(fields),
      key: entries.length === 1 ? entries[0]![0] : undefined,
    };
  }) as NamedVariantFn,
  /** Custom wire-compatible codec wrapper matching Rust `WireDescriptor::Custom` (`codec` identity + underlying wire schema). */
  custom: <W extends AnySchema>(codec: CodecIdentity, wire: W): CustomSchema<W> => {
    req(codec.namespace.length > 0);
    return makeNode('custom', wire.fixedWidth, wire.minSize, wire.depth, { codec, wire });
  },
} as const;
