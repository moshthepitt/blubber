import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  BlubberError,
  BlubberErrorCode,
  b,
  blubberJsonReplacer,
  decodeValue,
  encodeValue,
  encodeWireDescriptor,
  formatPath,
  isBlubberError,
  isNone,
  isSome,
  mapHas,
  mapToJsMap,
  none,
  some,
  unwrapOption,
} from 'blubber-client';
import { fromJsonValue, toJsonValue } from 'blubber-client/json';

const ADDR_A = '11111111111111111111111111111111';
const ADDR_B = 'TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA';

describe('Phase A DX: paths, maps, enums, options, custom, fixedPrefix, memcmpFilters, and JSON', () => {
  it('populates BlubberError.path and detail on nested encode and decode failures without losing (kind, code, offset)', () => {
    const Acct = b.account('dx:paths', {
      authority: b.address(),
      balances: b.map(b.u32(), b.u64()),
      items: b.list(b.struct({ flag: b.bool(), label: b.str() })),
      choice: b.enum([b.unit('Off'), b.tuple('Val', b.u16()), b.variant('Obj', { count: b.u8() })]),
      wrapped: b.taggedOption(b.u32()),
    });

    // 1. Encode: number passed to u64 inside map -> $.balances[1][1]
    assert.throws(
      () =>
        Acct.encode({
          authority: ADDR_A,
          balances: [
            [1, 10n],
            [2, 42 as unknown as bigint],
          ],
          items: [],
          choice: { __kind: 'Off' },
          wrapped: none(),
        }),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidSchema'));
        assert.equal(e.code, BlubberErrorCode.InvalidSchema);
        assert.equal(e.offset, null);
        assert.deepEqual(e.path, ['balances', 1, 1]);
        assert.equal(formatPath(e.path), '$.balances[1][1]');
        assert.match(e.message, /\$\.balances\[1\]\[1\]/);
        assert.match(e.message, /expected u64/);
        return true;
      },
    );

    // 2. Encode: invalid nested struct field inside list -> $.items[1].flag
    assert.throws(
      () =>
        Acct.encode({
          authority: ADDR_A,
          balances: [],
          items: [
            { flag: true, label: 'ok' },
            { flag: 1 as unknown as boolean, label: 'bad' },
          ],
          choice: { __kind: 'Off' },
          wrapped: none(),
        }),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidBool'));
        assert.deepEqual(e.path, ['items', 1, 'flag']);
        assert.match(e.message, /\$\.items\[1\]\.flag/);
        return true;
      },
    );

    // 3. Encode: invalid enum variant lists valid variant names
    assert.throws(
      () =>
        Acct.encode({
          authority: ADDR_A,
          balances: [],
          items: [],
          choice: { __kind: 'Bogus' } as never,
          wrapped: none(),
        }),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidTag'));
        assert.deepEqual(e.path, ['choice']);
        assert.match(e.message, /Off, Val, Obj/);
        return true;
      },
    );

    // 4. Encode: invalid taggedOption payload -> $.wrapped.value
    assert.throws(
      () =>
        Acct.encode({
          authority: ADDR_A,
          balances: [],
          items: [],
          choice: { __kind: 'Off' },
          wrapped: some(-1),
        }),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'ArithmeticOverflow'));
        assert.deepEqual(e.path, ['wrapped', 'value']);
        return true;
      },
    );

    // 5. Decode: corrupt bool byte inside $.items[0].flag preserves exact byte offset AND path
    const good = Acct.encode({
      authority: ADDR_A,
      balances: [[1, 100n]],
      items: [{ flag: true, label: 'hi' }],
      choice: { __kind: 'Val', value: 7 },
      wrapped: some(99),
    });
    // Corrupt flag byte: find where items[0].flag lives by corrupting a known valid encoding
    const bad = good.slice();
    // 12 header + 32 authority = 44; 4 var fields -> 3 dir u32s = 12 -> balances starts at 56.
    // balances: 4 count + 1*(4+8) = 16 -> items starts at 72.
    // items: 4 count + 1 elem -> elem 0 starts at 76, flag is byte 0 of elem 0 -> offset 76!
    assert.equal(bad[76], 1);
    bad[76] = 2;
    assert.throws(
      () => Acct.decode(bad),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidBool'));
        assert.equal(e.offset, 76);
        assert.deepEqual(e.path, ['items', 0, 'flag']);
        assert.match(e.message, /@76 at \$\.items\[0\]\.flag/);
        return true;
      },
    );

    // 6. formatPath quotes non-identifier field names cleanly
    assert.equal(formatPath(['a', 'weird.key', 3, 'ok_1']), '$.a["weird.key"][3].ok_1');
  });

  it('produces actionable diffs in assertContract, fieldOffset, and nullable option undefined rejection', () => {
    const Acct = b.account('dx:contract', {
      owner: b.address(),
      count: b.u64(),
      note: b.str(),
    });

    assert.throws(
      () => Acct.assertContract({ discriminatorHex: '0000000000000000', minAccountLen: 999 }),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidSchema'));
        assert.match(e.message, /dx:contract/);
        assert.match(e.message, /discriminatorHex/);
        assert.match(e.message, /minAccountLen/);
        assert.match(e.message, /999/);
        return true;
      },
    );

    assert.throws(
      () => Acct.fieldOffset('note' as never),
      (e: unknown) => {
        assert.ok(isBlubberError(e, 'InvalidSchema'));
        assert.match(e.message, /owner/);
        assert.match(e.message, /count/);
        return true;
      },
    );

    const optSchema = b.option(b.u32());
    assert.throws(
      () => encodeValue(optSchema, undefined as unknown as null),
      (e: unknown) => isBlubberError(e, 'InvalidSchema') && /use null/.test(e.message),
    );
    const fixedOptSchema = b.fixedOption(b.u32());
    assert.throws(
      () => encodeValue(fixedOptSchema, undefined as unknown as null),
      (e: unknown) => isBlubberError(e, 'InvalidSchema') && /use null/.test(e.message),
    );
  });

  it('supports { as: "map" }, MapSchema.get/has, mapHas, mapToJsMap, and blubberJsonReplacer on Map', () => {
    const jsMapSchema = b.map(b.address(), b.u64(), { as: 'map' });
    const entriesSchema = b.map(b.u32(), b.str());

    // Runtime rejection of { as: 'map' } on b.bytes(N)
    assert.throws(
      () => b.map(b.bytes(4), b.u8(), { as: 'map' as never }),
      (e: unknown) => isBlubberError(e, 'InvalidSchema') && /primitive key/.test(e.message),
    );

    // Encode unsorted JS Map -> decode directly to canonical-order ReadonlyMap
    const inputMap = new Map<string, bigint>([
      [ADDR_B, 200n],
      [ADDR_A, 100n],
    ]);
    const encoded = encodeValue(jsMapSchema, inputMap);
    const decoded = decodeValue(jsMapSchema, encoded);
    assert.ok(decoded instanceof Map);
    assert.equal(decoded.size, 2);
    assert.equal(decoded.get(ADDR_A as never), 100n);
    assert.equal(decoded.get(ADDR_B as never), 200n);
    // Re-encoding the decoded ReadonlyMap produces byte-identical output
    assert.deepEqual(encodeValue(jsMapSchema, decoded), encoded);
    // JSON replacer converts Map -> [k, v][] and bigint -> string
    const json = JSON.parse(JSON.stringify(decoded, blubberJsonReplacer)) as [string, string][];
    assert.equal(json.length, 2);
    assert.ok(json.some(([k, v]) => k === ADDR_A && v === '100'));

    // Empty { as: 'map' } decodes to empty Map
    const emptyDecoded = decodeValue(jsMapSchema, encodeValue(jsMapSchema, []));
    assert.ok(emptyDecoded instanceof Map && emptyDecoded.size === 0);

    // Schema-bound .get / .has (including destructured!) + mapHas + mapToJsMap
    const encEntries = encodeValue(entriesSchema, [
      [30, 'thirty'],
      [10, 'ten'],
      [20, 'twenty'],
    ]);
    const decEntries = decodeValue(entriesSchema, encEntries);
    const { get, has } = entriesSchema;
    assert.equal(entriesSchema.get(decEntries, 20), 'twenty');
    assert.equal(get(decEntries, 10), 'ten');
    assert.equal(get(decEntries, 99), undefined);
    assert.equal(entriesSchema.has(decEntries, 30), true);
    assert.equal(has(decEntries, 99), false);
    assert.equal(mapHas(decEntries, 20, b.u32()), true);
    assert.equal(mapHas(decEntries, 21, b.u32()), false);

    const converted = mapToJsMap(decEntries);
    assert.ok(converted instanceof Map);
    assert.equal(converted.get(10), 'ten');
  });

  it('supports auto-sequential + sparse enum tags, option helpers, and b.custom', () => {
    // Auto-sequential tags: 0, 1, 5 (explicit), 6 (auto after 5)
    const AutoEnum = b.enum([
      b.unit('Zero'),
      b.tuple('One', b.u16()),
      b.variant('Five', 5, { x: b.u8(), y: b.u8() }),
      b.unit('Six'),
    ]);
    assert.deepEqual(
      AutoEnum.variants.map((v) => [v.name, v.tag]),
      [
        ['Zero', 0],
        ['One', 1],
        ['Five', 5],
        ['Six', 6],
      ],
    );
    const encSix = encodeValue(AutoEnum, { __kind: 'Six' });
    assert.deepEqual(encSix, new Uint8Array([6]));
    assert.deepEqual(decodeValue(AutoEnum, encSix), { __kind: 'Six' });
    const encFive = encodeValue(AutoEnum, { __kind: 'Five', x: 3, y: 4 });
    assert.deepEqual(decodeValue(AutoEnum, encFive), { __kind: 'Five', x: 3, y: 4 });

    // Option helpers: some, none, isSome, isNone, unwrapOption, b.option(..., { tagged: true })
    const opt = b.option(b.u32(), { tagged: true });
    const s = some(77);
    const n = none<number>();
    assert.equal(isSome(s), true);
    assert.equal(isNone(s), false);
    assert.equal(unwrapOption(s), 77);
    assert.equal(isSome(n), false);
    assert.equal(isNone(n), true);
    assert.equal(unwrapOption(n), null);
    assert.deepEqual(decodeValue(opt, encodeValue(opt, s)), { __option: 'Some', value: 77 });
    assert.deepEqual(decodeValue(opt, encodeValue(opt, n)), { __option: 'None' });

    // b.custom: matches WireDescriptor tag 10 + encodes/decodes via wire schema
    const customU64 = b.custom({ namespace: 'demo:custom_u64', epoch: 2 }, b.u64());
    assert.equal(customU64.fixedWidth, 8);
    const desc = encodeWireDescriptor(customU64);
    assert.equal(desc[4], 10); // format_version (4 B) + WireDescriptor::Custom tag (10)
    const encCustom = encodeValue(customU64, 1234567890123n);
    assert.equal(decodeValue(customU64, encCustom), 1234567890123n);
    // Reject null payload and reversed (payload, tag) 3rd-arg misuse cleanly with BlubberError
    assert.throws(
      () => b.tuple('Bad', null as never),
      (e: unknown) => isBlubberError(e, 'InvalidSchema'),
    );
    assert.throws(
      () => b.variant('Bad', null as never),
      (e: unknown) => isBlubberError(e, 'InvalidSchema'),
    );
    assert.throws(
      () => (b.tuple as (...args: unknown[]) => unknown)('Bad', b.u64(), 10),
      (e: unknown) => isBlubberError(e, 'InvalidSchema'),
    );
  });

  it('supports decodeFixedPrefix, tryDecodeEnvelope, and contiguous memcmpFilters coalescing', () => {
    const Acct = b.account('dx:prefix', {
      authority: b.address(), // offset 12..44 (32 B)
      status: b.u8(), // offset 44..45 (1 B)
      note: b.str(), // variable (does NOT split fixed prefix!)
      tier: b.u16(), // offset 45..47 (2 B) — contiguous with status!
      flags: b.u8(), // offset 47..48 (1 B)
      tail: b.u64(), // offset 48..56 (8 B)
    });
    assert.equal(Acct.fixedPrefixLen, 56);
    assert.deepEqual(Acct.fixedPrefixDataSlice, { offset: 0, length: 56 });

    const fullBytes = Acct.encode(
      {
        authority: ADDR_A,
        status: 3,
        note: 'x'.repeat(2000),
        tier: 512,
        flags: 7,
        tail: 9999999999n,
      },
      { storageLen: 4096 },
    );
    const slice = fullBytes.subarray(0, Acct.fixedPrefixLen);

    // 1. Decode only the 56-byte dataSlice without storageLen
    const p1 = Acct.decodeFixedPrefix(slice);
    assert.equal(p1.data.authority, ADDR_A);
    assert.equal(p1.data.status, 3);
    assert.equal(p1.data.tier, 512);
    assert.equal(p1.data.flags, 7);
    assert.equal(p1.data.tail, 9999999999n);
    assert.equal(p1.usedLen, 56 + 2000);
    assert.equal(p1.storageLen, null);
    assert.equal(p1.spareLen, null);

    // 2. Decode with storageLen (e.g. Number(account.space)) populates storageLen + spareLen
    const p2 = Acct.decodeFixedPrefix(slice, { storageLen: 4096 });
    assert.equal(p2.storageLen, 4096);
    assert.equal(p2.spareLen, 4096 - p2.usedLen);

    // 3. Rejects usedLen > storageLen with UsedLength
    assert.throws(
      () => Acct.decodeFixedPrefix(slice, { storageLen: 100 }),
      (e: unknown) => isBlubberError(e, 'UsedLength') && e.offset === 8,
    );

    // 4. Rejects slice shorter than fixedPrefixLen with Truncated @12
    assert.throws(
      () => Acct.decodeFixedPrefix(slice.subarray(0, 55)),
      (e: unknown) => isBlubberError(e, 'Truncated') && e.offset === 12,
    );

    // 5. tryDecodeEnvelope returns ok/error result cleanly
    const envOk = Acct.tryDecodeEnvelope(fullBytes);
    assert.equal(envOk.ok, true);
    if (envOk.ok) {
      assert.equal(envOk.value.spareLen, 4096 - envOk.value.usedLen);
    }
    const envErr = Acct.tryDecodeEnvelope(new Uint8Array(4));
    assert.equal(envErr.ok, false);
    if (!envErr.ok) assert.equal(envErr.error.kind, 'Truncated');

    // 6. memcmpFilters coalesces contiguous fields (authority + status + tier = 35 B at offset 12)
    //    and emits a separate filter for non-contiguous tail (offset 48)
    const coalesced = Acct.memcmpFilters({
      authority: ADDR_A,
      status: 3,
      tier: 512,
      tail: 9999999999n,
    });
    assert.equal(coalesced.length, 3); // disc (offset 0) + [12..47] (35 B) + [48..56] (8 B)
    assert.equal(coalesced[0]!.memcmp.offset, 0n);
    assert.equal(coalesced[1]!.memcmp.offset, 12n);
    assert.equal(Buffer.from(coalesced[1]!.memcmp.bytes, 'base64').length, 35);
    assert.equal(coalesced[2]!.memcmp.offset, 48n);
    assert.equal(Buffer.from(coalesced[2]!.memcmp.bytes, 'base64').length, 8);

    // base58 encoding option works too
    const b58Filters = Acct.memcmpFilters({ status: 3 }, { encoding: 'base58' });
    assert.equal(b58Filters[0]!.memcmp.encoding, 'base58');
    assert.equal(b58Filters[1]!.memcmp.encoding, 'base58');

    // Single fixed field > 128 B is chunked into <= 128 B RPC-safe memcmp filters
    const Wide = b.account('dx:wide', { big: b.bytes(200) });
    const wideFilters = Wide.memcmpFilters({ big: new Uint8Array(200).fill(0xab) });
    assert.equal(wideFilters.length, 3); // disc + 128 B + 72 B
    assert.equal(wideFilters[1]!.memcmp.offset, 12n);
    assert.equal(Buffer.from(wideFilters[1]!.memcmp.bytes, 'base64').length, 128);
    assert.equal(wideFilters[2]!.memcmp.offset, 140n);
    assert.equal(Buffer.from(wideFilters[2]!.memcmp.bytes, 'base64').length, 72);
  });

  it('round-trips lossless JSON via blubber-client/json without corrupting numeric/hex strings', () => {
    const Complex = b.account('dx:json', {
      authority: b.address(),
      bigU: b.u64(),
      bigI: b.i128(),
      nanF: b.f64(),
      infF: b.f32(),
      negInfF: b.f64(),
      fixedRaw: b.bytes(4),
      blob: b.byteList(),
      numericStr: b.str(),
      hexStr: b.str(),
      entries: b.map(b.u16(), b.u64()),
      jsMap: b.map(b.address(), b.u64(), { as: 'map' }),
      optNull: b.option(b.u64()),
      optTagged: b.taggedOption(b.bytes(2)),
      customVal: b.custom({ namespace: 'dx:c', epoch: 0 }, b.u64()),
      choice: b.enum([b.unit('Idle'), b.variant('Pay', { to: b.address(), amount: b.u64() })]),
    });

    const original = {
      authority: ADDR_A as never,
      bigU: 18446744073709551615n,
      bigI: -170141183460469231731687303715884105728n,
      nanF: Number.NaN,
      infF: Number.POSITIVE_INFINITY,
      negInfF: Number.NEGATIVE_INFINITY,
      fixedRaw: new Uint8Array([0xde, 0xad, 0xbe, 0xef]),
      blob: new Uint8Array([1, 2, 3]),
      numericStr: '12345678901234567890',
      hexStr: 'deadbeef',
      entries: [[7, 999n] as const],
      jsMap: new Map([[ADDR_A as never, 50n]]),
      optNull: null,
      optTagged: some(new Uint8Array([0x0a, 0x0b])),
      customVal: 42n,
      choice: { __kind: 'Pay' as const, to: ADDR_B as never, amount: 777n },
    };

    const jsonObj = toJsonValue(Complex, original);
    const wireJson = JSON.parse(JSON.stringify(jsonObj));
    assert.equal(wireJson.bigU, '18446744073709551615');
    assert.equal(wireJson.nanF, 'NaN');
    assert.equal(wireJson.infF, 'Infinity');
    assert.equal(wireJson.negInfF, '-Infinity');
    assert.equal(wireJson.fixedRaw, 'deadbeef');
    assert.equal(wireJson.numericStr, '12345678901234567890');
    assert.equal(wireJson.hexStr, 'deadbeef');

    const restored = fromJsonValue(Complex, wireJson);
    assert.equal(restored.bigU, original.bigU);
    assert.equal(restored.bigI, original.bigI);
    assert.ok(Number.isNaN(restored.nanF));
    assert.equal(restored.infF, Number.POSITIVE_INFINITY);
    assert.equal(restored.negInfF, Number.NEGATIVE_INFINITY);
    assert.deepEqual(restored.fixedRaw, original.fixedRaw);
    assert.deepEqual(restored.blob, original.blob);
    assert.equal(restored.numericStr, '12345678901234567890');
    assert.equal(restored.hexStr, 'deadbeef');
    assert.ok(restored.jsMap instanceof Map);
    assert.equal(restored.jsMap.get(ADDR_A as never), 50n);
    assert.deepEqual(restored.choice, original.choice);

    // Invalid JSON throws a single shared BlubberError instance (instanceof BlubberError === true!) with .path
    assert.throws(
      () => fromJsonValue(Complex, { ...wireJson, bigU: 42 }),
      (e: unknown) => {
        assert.ok(e instanceof BlubberError);
        assert.ok(isBlubberError(e, 'InvalidSchema'));
        assert.deepEqual(e.path, ['bigU']);
        return true;
      },
    );

    // Malformed map pair carries [i] path segment, and duplicate keys in { as: 'map' } throw DuplicateKey
    assert.throws(
      () => fromJsonValue(Complex, { ...wireJson, entries: [[7, '999'], 'not-a-pair'] }),
      (e: unknown) => isBlubberError(e, 'InvalidSchema') && e.path.join('.') === 'entries.1',
    );
    assert.throws(
      () => fromJsonValue(Complex, { ...wireJson, jsMap: [[ADDR_A, '1'], [ADDR_A, '2']] }),
      (e: unknown) => isBlubberError(e, 'DuplicateKey') && e.path.join('.') === 'jsMap.1.0',
    );
  });
});
