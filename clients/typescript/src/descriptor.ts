import { sha256 } from '@noble/hashes/sha2.js';
import { addU32, bytesOf, concatBytes, encodeU32s, encodeUtf8, inRange, req } from './codec-primitives.js';

/** Canonical ordering domain for a Blubber `MapKey`. */
export type KeyDomainName = 'unsigned' | 'signed' | 'bool' | 'raw';

/** Identity for a handwritten custom `Schema` or `MapKey` codec. */
export interface CodecIdentity {
  readonly namespace: string;
  readonly epoch: number;
}

/** Canonical descriptor for a map key inside a `WireDescriptorNode`. */
export interface WireKeyDescriptor {
  readonly domain: KeyDomainName;
  readonly width: number;
  readonly codec?: CodecIdentity;
}

/** Canonical descriptor for a single enum variant inside a `WireDescriptorNode`. */
export interface WireVariantDescriptor {
  readonly tag: number;
  readonly payload?: WireDescriptorNode;
}

/** Canonical Format 1 wire descriptor AST hashed into automatic account discriminators. */
export type WireDescriptorNode =
  | { readonly kind: 'unsigned'; readonly width: 1 | 2 | 4 | 8 | 16 }
  | { readonly kind: 'signed'; readonly width: 1 | 2 | 4 | 8 | 16 }
  | { readonly kind: 'bool' }
  | { readonly kind: 'f32' }
  | { readonly kind: 'f64' }
  | { readonly kind: 'raw'; readonly width: number }
  | { readonly kind: 'str' }
  | { readonly kind: 'option'; readonly child: WireDescriptorNode }
  | { readonly kind: 'fixedOption'; readonly child: WireDescriptorNode }
  | { readonly kind: 'list'; readonly child: WireDescriptorNode }
  | { readonly kind: 'map'; readonly key: WireKeyDescriptor; readonly value: WireDescriptorNode }
  | { readonly kind: 'struct'; readonly fields: readonly WireDescriptorNode[] }
  | { readonly kind: 'enum'; readonly rule: 1 | 2 | 3; readonly variants: readonly WireVariantDescriptor[] }
  | { readonly kind: 'custom'; readonly codec: CodecIdentity; readonly wire: WireDescriptorNode };

const NODE_TAGS: Readonly<Record<string, number>> = {
  unsigned: 1,
  signed: 2,
  bool: 3,
  raw: 4,
  address: 4,
  str: 5,
  option: 6,
  fixedOption: 6,
  list: 7,
  byteList: 7,
  map: 8,
  struct: 9,
  custom: 10,
  enum: 11,
  f32: 13,
  f64: 14,
};
const tagOf = (key: string): number => (Object.hasOwn(NODE_TAGS, key) ? NODE_TAGS[key]! : 0);
const cat = (...parts: Uint8Array[]): Uint8Array => concatBytes(parts);
const lengthPrefixed = (bytes: Uint8Array): Uint8Array => cat(encodeU32s(bytes.length), bytes);
const badIntWidth = (w: number): boolean => w < 1 || w > 16 || (w & (w - 1)) !== 0;

function encodeCodecIdentity(codec: CodecIdentity): Uint8Array {
  const ns = encodeUtf8(codec.namespace);
  req(ns.length);
  return cat(lengthPrefixed(ns), encodeU32s(codec.epoch));
}

function encodeDescriptorNode(raw: unknown): readonly [Uint8Array, number | null] {
  const node = raw as Record<string, unknown>;
  const kind = node.kind as string;
  const tag = tagOf(kind);
  req(tag);

  if (tag === 3 || tag === 5 || tag > 12) {
    return [bytesOf(tag), tag === 5 ? null : tag === 3 ? 1 : tag * 4 - 48];
  }
  if (tag <= 4) {
    const width = kind === 'address' ? 32 : (node.width as number);
    req(tag === 4 ? width > 0 : !badIntWidth(width));
    return [cat(bytesOf(tag), encodeU32s(width)), width];
  }
  if (tag <= 7) {
    const [childBytes, childWidth] = encodeDescriptorNode(
      kind === 'byteList' ? { kind: 'unsigned', width: 1 } : node.child,
    );
    const isFixed = kind === 'fixedOption';
    req(!isFixed || childWidth !== null);
    return [cat(bytesOf(tag, isFixed ? 2 : 1), lengthPrefixed(childBytes)), isFixed ? addU32(1, childWidth!) : null];
  }
  if (tag === 8) {
    const key = node.key as WireKeyDescriptor;
    const domain = tagOf(key.domain);
    const width = key.width;
    const codec = key.codec ?? (node.keyCodec as CodecIdentity | undefined);
    req(inRange(domain, 1, 4) && width > 0 && (domain === 3 ? width === 1 : domain > 2 || !badIntWidth(width)));
    const keyBytes = cat(bytesOf(domain), encodeU32s(width), bytesOf(codec ? 1 : 0), ...(codec ? [encodeCodecIdentity(codec)] : []));
    return [cat(bytesOf(tag, 1), lengthPrefixed(keyBytes), lengthPrefixed(encodeDescriptorNode(node.value)[0])), null];
  }
  if (tag === 9) {
    const fields = Object.values(node.fields as Record<string, unknown>);
    req(inRange(fields.length, 1, 0xffff));
    let fixedCount = 0;
    let varCount = 0;
    let fixedBytes = 0;
    const rows = fields.flatMap((field, index) => {
      const [fieldBytes, width] = encodeDescriptorNode(field);
      const isVar = width === null;
      const offset = isVar ? 0 : fixedBytes;
      if (!isVar) fixedBytes = addU32(fixedBytes, width);
      return [encodeU32s(index), bytesOf(isVar ? 1 : 0), encodeU32s(isVar ? varCount++ : fixedCount++, offset), lengthPrefixed(fieldBytes)];
    });
    return [cat(bytesOf(tag), encodeU32s(fixedBytes, fixedCount, varCount, fields.length), ...rows), varCount > 0 ? null : fixedBytes];
  }
  if (tag === 10) {
    const [wireBytes, wireWidth] = encodeDescriptorNode(node.wire);
    return [cat(bytesOf(tag), encodeCodecIdentity(node.codec as CodecIdentity), lengthPrefixed(wireBytes)), wireWidth];
  }

  const rule = node.rule as 1 | 2 | 3;
  const variants = node.variants as readonly { tag: number; payload?: unknown }[];
  req(inRange(variants.length, 1, 256));
  let minWidth = Infinity;
  let maxWidth = -1;
  const body = variants.flatMap((variant, index) => {
    req(index === 0 || variants[index - 1]!.tag < variant.tag);
    const encoded = variant.payload ? encodeDescriptorNode(variant.payload) : null;
    req(!encoded || rule === 1 || encoded[1] !== null);
    if (rule > 1) {
      const w = encoded ? encoded[1]! : 0;
      minWidth = Math.min(minWidth, w);
      maxWidth = Math.max(maxWidth, w);
    }
    return encoded ? [bytesOf(variant.tag, 1), lengthPrefixed(encoded[0])] : [bytesOf(variant.tag, 0)];
  });
  req(rule === 1 || (minWidth < maxWidth) === (rule === 3));
  return [cat(bytesOf(tag, rule), encodeU32s(variants.length), ...body), rule > 1 ? addU32(1, maxWidth) : null];
}

/** Encode a schema or `WireDescriptorNode` into Blubber's canonical wire descriptor bytes. */
export const encodeWireDescriptor = (node: WireDescriptorNode | { readonly kind: string }): Uint8Array =>
  cat(encodeU32s(1), encodeDescriptorNode(node)[0]);

/** Compute Blubber's 8-byte layout-bound SHA-256 account discriminator from namespace, epoch and descriptor bytes. */
export function computeAccountIdentity(namespace: string, epoch: number, descriptorBytes: Uint8Array): Uint8Array {
  const discriminator = sha256(
    cat(
      encodeUtf8('blubber\0schema\0'),
      encodeU32s(1),
      lengthPrefixed(encodeUtf8(namespace)),
      encodeU32s(epoch),
      lengthPrefixed(descriptorBytes),
    ),
  ).slice(0, 8);
  req(discriminator.some(Boolean));
  return discriminator;
}
