import { checkDepth, checkIntRange, encodeAddress, encodeBase58, fail, getMeta, req } from './core.js';
import { prependErrorPath } from './errors.js';

/** @internal Shared helpers for subpath exports (`blubber-client/json`). */
export const _j = { d: checkDepth, i: checkIntRange, a: encodeAddress, b: encodeBase58, f: fail, m: getMeta, p: prependErrorPath, r: req };

export {
  BlubberError, BlubberErrorCode, errorKindFromCustomCode, formatPath, isBlubberError,
  type BlubberErrorCodeMap, type BlubberErrorKind, type PathSegment,
} from './errors.js';

export {
  HEADER_LEN, FLAG_CLOSED, FLAG_CPI_LOCK, MAX_DEPTH, WIRE_VERSION,
  decodeValue, encodeAccountInto, encodeValue, mapGet, mapHas, parseEnvelope,
  viewAccount, viewAccountUnchecked, viewValue, viewValueUnchecked,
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
  type BlubberCodec, type BlubberDecoder, type BlubberEncoder, type ChunkedListSchema,
  type ContractExpectation, type DataSlice, type EnumOptions, type EnumSchema,
  type FieldMap, type FixedFieldKeys, type FixedFieldMap, type FixedFieldsIn,
  type FixedFieldsOut, type FlatListSchema, type FlatMapSchema, type FlatSetSchema,
  type Infer, type InferInput, type MapMode, type MemcmpFilter, type MemcmpOptions,
  type NewtypeSchema, type PagedMapSchema, type PagedSetSchema, type PrimitiveKeySchema,
  type RegistryDecoded, type RegistryViewed, type Schema, type SetMode, type Simplify,
  type StructIn, type StructOptions, type StructOut, type StructSchema, type TaggedOption,
} from './schema.js';
