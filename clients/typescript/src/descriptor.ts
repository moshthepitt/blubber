import { sha256 } from '@noble/hashes/sha2.js';
import { addU32, checkU32, encodeUtf8, inRange, req } from './codec-primitives.js';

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

const TAG_LIST = ' unsigned signed bool raw str option list map struct custom enum  f32 f64'.split(' ');
const tagOf = (key: string): number =>
  key === 'address' ? 4 : key === 'fixedOption' ? 6 : key === 'byteList' ? 7 : TAG_LIST.indexOf(key);
const badIntWidth = (w: number): boolean => w < 1 || w > 16 || (w & (w - 1)) !== 0;

const pushU32 = (out: number[], ...vals: number[]): void => {
  for (const v of vals) (checkU32(v), out.push(v, v >>> 8, v >>> 16, v >>> 24));
};

const pushLP = (out: number[], b: Iterable<number> & { readonly length: number }): void => (pushU32(out, b.length), out.push(...b), undefined);

const pushStr = (out: number[], s: string, nonempty = false): void => {
  const b = encodeUtf8(s);
  if (nonempty) req(b.length);
  pushLP(out, b);
};

const pushCodec = (out: number[], codec: CodecIdentity): void => (pushStr(out, codec.namespace, true), pushU32(out, codec.epoch));

function encodeDescriptorNode(raw: unknown): readonly [number[], number | null] {
  const node = raw as Record<string, unknown>;
  const kind = node.kind as string;
  const tag = tagOf(kind);
  req(tag > 0);
  const out: number[] = [tag];

  if (tag === 3 || tag === 5 || tag > 12) {
    return [out, tag === 5 ? null : tag === 3 ? 1 : tag * 4 - 48];
  }
  if (tag <= 4) {
    const width = kind === 'address' ? 32 : (node.width as number);
    req(tag === 4 ? width > 0 : !badIntWidth(width));
    return pushU32(out, width), [out, width];
  }
  if (tag <= 7) {
    const [childBytes, childWidth] = encodeDescriptorNode(kind === 'byteList' ? { kind: 'unsigned', width: 1 } : node.child);
    const isFixed = kind === 'fixedOption';
    req(!isFixed || childWidth !== null);
    return out.push(isFixed ? 2 : 1), pushLP(out, childBytes), [out, isFixed ? addU32(1, childWidth!) : null];
  }
  if (tag === 8) {
    const key = node.key as WireKeyDescriptor;
    const domain = tagOf(key.domain);
    const width = key.width;
    const codec = key.codec ?? (node.keyCodec as CodecIdentity | undefined);
    req(inRange(domain, 1, 4) && width > 0 && (domain === 3 ? width === 1 : domain > 2 || !badIntWidth(width)));
    const kb: number[] = [domain];
    pushU32(kb, width);
    kb.push(codec ? 1 : 0);
    if (codec) pushCodec(kb, codec);
    out.push(1);
    pushLP(out, kb);
    pushLP(out, encodeDescriptorNode(node.value)[0]);
    return [out, null];
  }
  if (tag === 9) {
    const fields = Object.values(node.fields as Record<string, unknown>);
    req(inRange(fields.length, 1, 0xffff));
    let fixedCount = 0;
    let varCount = 0;
    let fixedBytes = 0;
    const rows: number[] = [];
    for (let i = 0; i < fields.length; i++) {
      const [fb, w] = encodeDescriptorNode(fields[i]);
      const isVar = w === null;
      const off = isVar ? 0 : fixedBytes;
      if (!isVar) fixedBytes = addU32(fixedBytes, w);
      pushU32(rows, i);
      rows.push(isVar ? 1 : 0);
      pushU32(rows, isVar ? varCount++ : fixedCount++, off);
      pushLP(rows, fb);
    }
    pushU32(out, fixedBytes, fixedCount, varCount, fields.length);
    out.push(...rows);
    return [out, varCount > 0 ? null : fixedBytes];
  }
  if (tag === 10) {
    const [wb, ww] = encodeDescriptorNode(node.wire);
    return pushCodec(out, node.codec as CodecIdentity), pushLP(out, wb), [out, ww];
  }

  const rule = node.rule as 1 | 2 | 3;
  req(inRange(rule, 1, 3));
  const variants = node.variants as readonly { tag: number; payload?: unknown }[];
  req(inRange(variants.length, 1, 256));
  out.push(rule);
  pushU32(out, variants.length);
  let minWidth = Infinity;
  let maxWidth = -1;
  for (let i = 0; i < variants.length; i++) {
    const v = variants[i]!;
    req(inRange(v.tag, 0, 255));
    req(i === 0 || variants[i - 1]!.tag < v.tag);
    const enc = v.payload ? encodeDescriptorNode(v.payload) : null;
    req(!enc || rule === 1 || enc[1] !== null);
    if (rule > 1) {
      const w = enc ? enc[1]! : 0;
      if (w < minWidth) minWidth = w;
      if (w > maxWidth) maxWidth = w;
    }
    out.push(v.tag, enc ? 1 : 0);
    if (enc) pushLP(out, enc[0]);
  }
  req(rule === 1 || ((minWidth < maxWidth) === (rule === 3) && addU32(1, maxWidth) <= 128));
  return [out, rule > 1 ? addU32(1, maxWidth) : null];
}

/** Encode a schema or `WireDescriptorNode` into Blubber's canonical wire descriptor bytes. */
export const encodeWireDescriptor = (node: WireDescriptorNode | { readonly kind: string }): Uint8Array =>
  new Uint8Array([1, 0, 0, 0, ...encodeDescriptorNode(node)[0]]);

/** Compute Blubber's 8-byte layout-bound SHA-256 account discriminator from namespace, epoch and descriptor bytes. */
export function computeAccountIdentity(namespace: string, epoch: number, descriptorBytes: Uint8Array): Uint8Array {
  const pre = [...encodeUtf8('blubber\0schema\0'), 1, 0, 0, 0];
  pushStr(pre, namespace);
  pushU32(pre, epoch);
  pushLP(pre, descriptorBytes);
  const discriminator = sha256(new Uint8Array(pre)).slice(0, 8);
  return req(discriminator.some(Boolean)), discriminator;
}
