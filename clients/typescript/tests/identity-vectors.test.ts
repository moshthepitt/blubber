import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import {
  b,
  computeAccountIdentity,
  encodeWireDescriptor,
  type AnyFixedSchema,
  type AnyKeySchema,
  type AnySchema,
  type WireDescriptorNode,
  type WireKeyDescriptor,
  type WireVariantDescriptor,
} from 'blubber-client';

interface IdentityVector {
  name: string;
  namespace: string;
  epoch: number;
  wire: unknown;
  descriptor_hex: string;
  identity_hex: string;
  override?: number[];
}

interface IdentityVectorsFile {
  encoding_version: number;
  vectors: IdentityVector[];
  enum_vectors: IdentityVector[];
  fixed_option_vectors: IdentityVector[];
}

const VECTORS: IdentityVectorsFile = JSON.parse(
  readFileSync(new URL('../../../verification/identity-vectors.json', import.meta.url), 'utf8'),
) as IdentityVectorsFile;

function toHex(bytes: Uint8Array): string {
  return Array.from(bytes, (x) => x.toString(16).padStart(2, '0')).join('');
}

function wireJsonToDescriptor(wire: unknown): WireDescriptorNode {
  if (wire === 'bool') return { kind: 'bool' };
  if (wire === 'str') return { kind: 'str' };
  if (wire === 'f32') return { kind: 'f32' };
  if (wire === 'f64') return { kind: 'f64' };
  const obj = wire as Record<string, unknown>;
  if ('unsigned' in obj) return { kind: 'unsigned', width: obj.unsigned as 1 | 2 | 4 | 8 | 16 };
  if ('signed' in obj) return { kind: 'signed', width: obj.signed as 1 | 2 | 4 | 8 | 16 };
  if ('raw' in obj) return { kind: 'raw', width: obj.raw as number };
  if ('option' in obj) return { kind: 'option', child: wireJsonToDescriptor(obj.option) };
  if ('fixed_option' in obj) return { kind: 'fixedOption', child: wireJsonToDescriptor(obj.fixed_option) };
  if ('list' in obj) return { kind: 'list', child: wireJsonToDescriptor(obj.list) };
  if ('struct' in obj) {
    return {
      kind: 'struct',
      fields: (obj.struct as unknown[]).map(wireJsonToDescriptor),
    };
  }
  if ('map' in obj) {
    const m = obj.map as { key: { domain: 'unsigned' | 'signed' | 'bool' | 'raw'; width: number }; value: unknown };
    const key: WireKeyDescriptor = { domain: m.key.domain, width: m.key.width };
    return { kind: 'map', key, value: wireJsonToDescriptor(m.value) };
  }
  if ('enum' in obj) {
    const e = obj.enum as { rule: 1 | 2 | 3; variants: { tag: number; child?: unknown }[] };
    const variants: WireVariantDescriptor[] = e.variants.map((v) =>
      v.child !== undefined ? { tag: v.tag, payload: wireJsonToDescriptor(v.child) } : { tag: v.tag },
    );
    return { kind: 'enum', rule: e.rule, variants };
  }
  throw new Error(`Unsupported wire JSON: ${JSON.stringify(wire)}`);
}

function wireJsonToKeySchema(key: { domain: string; width: number }): AnyKeySchema {
  if (key.domain === 'bool') return b.bool();
  if (key.domain === 'raw') return key.width === 32 ? b.address() : b.bytes(key.width);
  if (key.domain === 'unsigned') {
    const map = { 1: b.u8, 2: b.u16, 4: b.u32, 8: b.u64, 16: b.u128 } as const;
    return map[key.width as 1 | 2 | 4 | 8 | 16]();
  }
  if (key.domain === 'signed') {
    const map = { 1: b.i8, 2: b.i16, 4: b.i32, 8: b.i64, 16: b.i128 } as const;
    return map[key.width as 1 | 2 | 4 | 8 | 16]();
  }
  throw new Error(`Unsupported key domain: ${JSON.stringify(key)}`);
}

function wireJsonToSchema(wire: unknown, nestedFixedOpt = false): AnySchema {
  if (wire === 'bool') return b.bool();
  if (wire === 'str') return b.str();
  if (wire === 'f32') return b.f32();
  if (wire === 'f64') return b.f64();
  const obj = wire as Record<string, unknown>;
  if ('unsigned' in obj) {
    const m = { 1: b.u8, 2: b.u16, 4: b.u32, 8: b.u64, 16: b.u128 } as const;
    return m[obj.unsigned as 1 | 2 | 4 | 8 | 16]();
  }
  if ('signed' in obj) {
    const m = { 1: b.i8, 2: b.i16, 4: b.i32, 8: b.i64, 16: b.i128 } as const;
    return m[obj.signed as 1 | 2 | 4 | 8 | 16]();
  }
  if ('raw' in obj) return b.bytes(obj.raw as number);
  if ('option' in obj) return b.option(wireJsonToSchema(obj.option));
  if ('fixed_option' in obj) {
    const child = wireJsonToSchema(obj.fixed_option, true) as AnyFixedSchema;
    return nestedFixedOpt || child.kind === 'fixedOption'
      ? b.fixedOption(child, { tagged: true })
      : b.fixedOption(child);
  }
  if ('list' in obj) return b.list(wireJsonToSchema(obj.list));
  if ('map' in obj) {
    const m = obj.map as { key: { domain: string; width: number }; value: unknown };
    return b.map(wireJsonToKeySchema(m.key), wireJsonToSchema(m.value));
  }
  if ('struct' in obj) {
    const fields: Record<string, AnySchema> = {};
    (obj.struct as unknown[]).forEach((f, i) => {
      fields[`f${i}`] = wireJsonToSchema(f);
    });
    return b.struct(fields);
  }
  if ('enum' in obj) {
    const e = obj.enum as { rule: 1 | 2 | 3; variants: { tag: number; child?: unknown }[] };
    const vs = e.variants.map((v, i) =>
      v.child !== undefined ? b.tuple(`V${i}`, v.tag, wireJsonToSchema(v.child)) : b.unit(`V${i}`, v.tag),
    );
    if (e.rule === 1) return b.enum(vs);
    return b.fixedEnum(vs, { padded: e.rule === 3 });
  }
  throw new Error(`Unsupported wire JSON: ${JSON.stringify(wire)}`);
}

describe('Tier 1: identity-vectors.json parity', () => {
  it('matches all 27 standard account identity vectors bit-for-bit', () => {
    assert.equal(VECTORS.vectors.length, 27);
    for (const vec of VECTORS.vectors) {
      const desc = encodeWireDescriptor(wireJsonToDescriptor(vec.wire));
      assert.equal(toHex(desc), vec.descriptor_hex, `descriptor mismatch for ${vec.name}`);

      const fields: Record<string, AnySchema> = {};
      ((vec.wire as { struct: unknown[] }).struct).forEach((f, i) => {
        fields[`f${i}`] = wireJsonToSchema(f);
      });
      const acct = b.account(vec.namespace, fields, {
        epoch: vec.epoch,
        ...(vec.override ? { discriminator: Uint8Array.from(vec.override) } : {}),
      });
      assert.equal(toHex(acct.wireDescriptorBytes), vec.descriptor_hex, `account descriptor mismatch for ${vec.name}`);
      assert.equal(acct.discriminatorHex, vec.identity_hex, `discriminator mismatch for ${vec.name}`);
      assert.equal(acct.minAccountLen, 12 + acct.schema.minSize, `minAccountLen mismatch for ${vec.name}`);
    }
  });

  it('matches all 7 enum identity vectors (variable, equal fixed, padded fixed)', () => {
    assert.equal(VECTORS.enum_vectors.length, 7);
    for (const vec of VECTORS.enum_vectors) {
      const desc = encodeWireDescriptor(wireJsonToDescriptor(vec.wire));
      assert.equal(toHex(desc), vec.descriptor_hex, `enum descriptor mismatch for ${vec.name}`);
      const id = computeAccountIdentity(vec.namespace, vec.epoch, desc);
      assert.equal(toHex(id), vec.identity_hex, `enum identity mismatch for ${vec.name}`);

      // Also verify via live b.* schema builder!
      const schema = wireJsonToSchema(vec.wire);
      const liveDesc = encodeWireDescriptor(schema);
      assert.equal(toHex(liveDesc), vec.descriptor_hex, `live schema descriptor mismatch for ${vec.name}`);
      assert.equal(toHex(computeAccountIdentity(vec.namespace, vec.epoch, liveDesc)), vec.identity_hex);
    }
  });

  it('matches all 4 fixed_option identity vectors (including nested and derived account)', () => {
    assert.equal(VECTORS.fixed_option_vectors.length, 4);
    for (const vec of VECTORS.fixed_option_vectors) {
      const desc = encodeWireDescriptor(wireJsonToDescriptor(vec.wire));
      assert.equal(toHex(desc), vec.descriptor_hex, `fixed_option descriptor mismatch for ${vec.name}`);
      const id = computeAccountIdentity(vec.namespace, vec.epoch, desc);
      assert.equal(toHex(id), vec.identity_hex, `fixed_option identity mismatch for ${vec.name}`);

      const schema = wireJsonToSchema(vec.wire);
      const liveDesc = encodeWireDescriptor(schema);
      assert.equal(toHex(liveDesc), vec.descriptor_hex, `live fixed_option descriptor mismatch for ${vec.name}`);
      assert.equal(toHex(computeAccountIdentity(vec.namespace, vec.epoch, liveDesc)), vec.identity_hex);
    }
  });

  it('matches MyAccount worked demo contract (discriminator + minAccountLen)', () => {
    const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
    const RecordItem = b.struct({ name: b.str(), tags: b.list(b.u32()) });
    const MyAccount = b.account('account:MyAccount', {
      authority: b.address(),
      counter: b.u64(),
      records: b.list(RecordItem),
      balances: b.map(b.address(), b.u64()),
      labels: b.map(b.u16(), b.str()),
      note: b.str(),
      attachment: b.byteList(),
      memo: b.option(b.str()),
      limits: Limits,
    });
    MyAccount.assertContract({ discriminatorHex: '2ffd820243a58b8d', minAccountLen: 92 });
    assert.equal(MyAccount.fieldOffset('authority'), 12);
    assert.equal(MyAccount.fieldOffset('counter'), 44);
    assert.equal(MyAccount.fieldOffset('limits'), 52);
  });
});
