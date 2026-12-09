import { account, registry } from './account.js';
import { schemaBuilders } from './schema.js';

export const b = { ...schemaBuilders, account, registry } as const;

export {
  BlubberError,
  BlubberErrorCode,
  errorKindFromCustomCode,
  isBlubberError,
  type BlubberErrorCodeMap,
  type BlubberErrorKind,
} from './errors.js';

export { blubberJsonReplacer, decodeValue, encodeValue, mapGet, type DecodeOptions, type EncodeOptions } from './wire.js';

export {
  computeAccountIdentity,
  encodeWireDescriptor,
  type CodecIdentity,
  type KeyDomainName,
  type WireDescriptorNode,
  type WireKeyDescriptor,
  type WireVariantDescriptor,
} from './descriptor.js';

export type { Address, Base58EncodedBytes, Base64EncodedBytes, ReadonlyUint8Array } from './codec-primitives.js';

export type {
  AnyKeySchema,
  AnySchema,
  AnyVariant,
  FieldMap,
  Infer,
  InferInput,
  Schema,
  StructIn,
  StructOut,
  StructSchema,
  TaggedOption,
} from './schema.js';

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
  DecodeResult,
  FixedFieldKeys,
  MemcmpFilter,
  MemcmpOptions,
  RegistryDecoded,
} from './account.js';
