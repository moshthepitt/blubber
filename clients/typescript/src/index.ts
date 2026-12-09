import { account, registry } from './account.js';
import { schemaBuilders } from './schema.js';

/** Schema and account builder namespace (`b.u64()`, `b.str()`, `b.account(...)`, `b.registry(...)`). */
export type BlubberBuilders = typeof schemaBuilders & {
  readonly account: typeof account;
  readonly registry: typeof registry;
};

/** Schema and account builder namespace (`b.u64()`, `b.str()`, `b.account(...)`, `b.registry(...)`). */
export const b: BlubberBuilders = { ...schemaBuilders, account, registry };

export {
  BlubberError,
  BlubberErrorCode,
  errorKindFromCustomCode,
  formatPath,
  isBlubberError,
  type BlubberErrorCodeMap,
  type BlubberErrorKind,
  type PathSegment,
} from './errors.js';

export {
  blubberJsonReplacer,
  decodeValue,
  encodeValue,
  mapGet,
  mapHas,
  type DecodeOptions,
  type EncodeOptions,
} from './wire.js';

export {
  computeAccountIdentity,
  encodeWireDescriptor,
  type CodecIdentity,
  type KeyDomainName,
  type WireDescriptorNode,
  type WireKeyDescriptor,
  type WireVariantDescriptor,
} from './descriptor.js';

export {
  isNone,
  isSome,
  mapToJsMap,
  none,
  some,
  unwrapOption,
  type AnyFixedSchema,
  type AnyKeySchema,
  type AnySchema,
  type AnyVariant,
  type CustomSchema,
  type FieldMap,
  type FixedFieldMap,
  type Infer,
  type InferInput,
  type MapMode,
  type MapOptions,
  type MapSchema,
  type PrimitiveKeySchema,
  type Schema,
  type Simplify,
  type StructIn,
  type StructOut,
  type StructSchema,
  type TaggedOption,
} from './schema.js';

export type { Address, Base58EncodedBytes, Base64EncodedBytes, ReadonlyUint8Array } from './codec-primitives.js';

export type {
  AccountEncodeOptions,
  AccountEnvelope,
  AccountOptions,
  AccountRegistry,
  AccountSchema,
  AnyAccountSchema,
  Base58MemcmpFilter,
  Base64MemcmpFilter,
  BlubberCodec,
  BlubberDecoder,
  BlubberEncoder,
  ContractExpectation,
  DataSlice,
  DecodeResult,
  FixedFieldKeys,
  FixedFieldsIn,
  FixedFieldsOut,
  FixedPrefixDecodeOptions,
  FixedPrefixEnvelope,
  MemcmpFilter,
  MemcmpOptions,
  RegistryDecoded,
} from './account.js';
