import { sha256 } from '@noble/hashes/sha2.js';
import * as P from './codec-primitives.js';

export type KeyDomainName = 'unsigned' | 'signed' | 'bool' | 'raw';
export interface CodecIdentity { readonly namespace: string; readonly epoch: number; }
export interface WireKeyDescriptor { readonly domain: KeyDomainName; readonly width: number; readonly codec?: CodecIdentity; }
export interface WireVariantDescriptor { readonly tag: number; readonly payload?: WireDescriptorNode; }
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

const TAG: Record<string, number> = { unsigned: 1, signed: 2, bool: 3, raw: 4, str: 5, option: 6, fixedOption: 6, list: 7, map: 8, struct: 9, custom: 10, enum: 11, f32: 13, f64: 14 };
const lp = (b: Uint8Array) => P.cat([P.b32(b.length), b]);
const badW = (w: number) => w < 1 || w > 16 || (w & (w - 1)) !== 0;
const encCodec = (c: CodecIdentity) => { const ns = P.encodeUtf8(c.namespace); P.req(ns.length); return P.cat([lp(ns), P.b32(c.epoch)]); };

function encNode(raw: unknown): readonly [Uint8Array, number | null] {
  const n = raw as Record<string, unknown>, k = n.kind as string, t = TAG[k];
  P.req(t);
  if (t === 3 || t === 5 || t! > 12) return [P.of(t!), t === 5 ? null : t === 3 ? 1 : t === 13 ? 4 : 8];
  if (t! <= 4) { const w = n.width as number; P.req(t === 4 ? w > 0 : !badW(w)); return [P.cat([P.of(t!), P.b32(w)]), w]; }
  if (t! <= 7) { const [cb, cw] = encNode(n.child), fx = k === 'fixedOption'; P.req(!fx || cw); return [P.cat([P.of(t!, fx ? 2 : 1), lp(cb)]), fx ? P.add(1, cw!) : null]; }
  if (t === 8) {
    const key = n.key as WireKeyDescriptor, d = TAG[key.domain]!, w = key.width, c = key.codec ?? (n.keyCodec as CodecIdentity | undefined);
    P.req(w > 0 && (d === 3 ? w === 1 : d > 2 || !badW(w)));
    return [P.cat([P.of(t, 1), lp(P.cat([P.of(d), P.b32(w), P.of(c ? 1 : 0), ...(c ? [encCodec(c)] : [])])), lp(encNode(n.value)[0])]), null];
  }
  if (t === 9) {
    const fs = Array.isArray(n.fields) ? n.fields : Object.values(n.fields as Record<string, unknown>);
    P.req(fs.length && fs.length <= 0xffff);
    let fo = 0, vo = 0, fb = 0;
    const rows = fs.flatMap((f, i) => {
      const [cb, w] = encNode(f), v = w === null, cur = v ? 0 : fb;
      if (!v) fb = P.add(fb, w);
      return [P.b32(i), P.of(v ? 1 : 0), P.b32(v ? vo++ : fo++, cur), lp(cb)];
    });
    return [P.cat([P.of(t), P.b32(fb, fo, vo, fs.length), ...rows]), vo ? null : fb];
  }
  if (t === 10) { const [wb, ww] = encNode(n.wire); return [P.cat([P.of(t), encCodec(n.codec as CodecIdentity), lp(wb)]), ww]; }
  const rule = n.rule as 1 | 2 | 3, vs = n.variants as readonly { tag: number; payload?: unknown }[];
  P.req(vs.length && vs.length <= 256);
  let lo = Infinity, hi = -1;
  const body = vs.flatMap((v, i) => {
    P.req(!i || vs[i - 1]!.tag < v.tag);
    const r = v.payload !== undefined ? encNode(v.payload) : null;
    P.req(!r || rule === 1 || r[1]);
    if (rule > 1) { const cw = r ? r[1]! : 0; lo = Math.min(lo, cw); hi = Math.max(hi, cw); }
    return r ? [P.of(v.tag, 1), lp(r[0])] : [P.of(v.tag, 0)];
  });
  P.req(rule === 1 || (rule === 2 ? lo === hi : lo < hi));
  return [P.cat([P.of(t!, rule), P.b32(vs.length), ...body]), rule > 1 ? P.add(1, hi) : null];
}

export const encodeWireDescriptor = (node: WireDescriptorNode | { readonly kind: string }): Uint8Array => P.cat([P.b32(1), encNode(node)[0]]);

export function computeAccountIdentity(namespace: string, epoch: number, descriptorBytes: Uint8Array): Uint8Array {
  const disc = sha256(P.cat([P.encodeUtf8('blubber\0schema\0'), P.b32(1), lp(P.encodeUtf8(namespace)), P.b32(epoch), lp(descriptorBytes)])).slice(0, 8);
  return P.req(disc.some((b) => b)), disc;
}
