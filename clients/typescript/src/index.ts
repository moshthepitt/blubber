import { checkDepth, checkIntRange, cmpU8, enc, encodeAddress, encodeBase58, fail, getMeta } from './core.js';
import { prependErrorPath } from './errors.js';

/** @internal Shared helpers for subpath exports (`blubber-client/kit` and `blubber-client/json`). */
export const _j = { d: checkDepth, i: checkIntRange, a: encodeAddress, b: encodeBase58, c: cmpU8, e: enc, f: fail, m: getMeta, p: prependErrorPath };

export {
  BlubberError, BlubberErrorCode, errorKindFromCustomCode, formatPath, isBlubberError,
  type BlubberErrorCodeMap, type BlubberErrorKind, type PathSegment,
} from './errors.js';

export {
  HEADER_LEN, FLAG_CLOSED, FLAG_CPI_LOCK, MAX_DEPTH, WIRE_VERSION,
  decodeValue, encodeAccountInto, encodeValue, mapGet, mapHas, parseEnvelope,
  viewAccount, viewAccountVerified, viewValue, viewValueVerified,
  type AccountEncodeOptions, type AccountEnvelope, type AccountView, type Address,
  type Base58EncodedBytes, type Base64EncodedBytes, type DecodeOptions, type DecodeResult,
  type EncodeOptions, type EnumMeta, type EnvelopeHeader, type FixedPrefixDecodeOptions,
  type FixedPrefixEnvelope, type ListView, type MapView, type ReadonlyUint8Array,
  type SetView, type StructMeta, type StructView, type TypedArrayFor, type ValueView,
} from './core.js';

export {
  account, b, computeAccountIdentity, encodeWireDescriptor, identityPreimage,
  isNone, isSome, mapToJsMap, none, registry, some, unwrapOption,
  type AccountOptions, type AccountRegistry, type AccountSchema, type AnyAccountSchema,
  type AnyFixedKeySchema, type AnyFixedSchema, type AnyKeySchema, type AnySchema,
  type AnyVariant, type ArraySchema, type Base58MemcmpFilter, type Base64MemcmpFilter,
  type BlubberCodec, type BlubberDecoder, type BlubberEncoder, type ContractExpectation,
  type DataSlice, type EnumOptions, type EnumSchema, type FieldMap, type FixedFieldKeys,
  type FixedFieldMap, type FixedFieldsIn, type FixedFieldsOut, type Infer, type InferInput,
  type ListSchema, type MapMode, type MapSchema, type MemcmpFilter, type MemcmpOptions,
  type MultiTupleVariant, type NamedVariant, type NewtypeSchema, type PrimitiveKeySchema,
  type RegistryDecoded, type RegistryViewed, type ResolvedVariantDef, type Schema,
  type SchemaMethods, type SetMode, type SetSchema, type Simplify, type StructIn,
  type StructOptions, type StructOut, type StructSchema, type TaggedOption, type TupleFields,
  type TupleVariant, type UnitVariant, type VariantDef,
} from './schema.js';
