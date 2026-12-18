import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { b, BlubberErrorCode, decodeValue, encodeValue, isBlubberError } from '../dist/index.js';

describe('v0.5 two-pass encoder, UTF-8 linear scanner, and security hardening', () => {
  const PaddedEnum = b.fixedEnum(
    [b.unit('Empty', 0), b.tuple('Small', 1, b.u8()), b.tuple('Big', 2, b.u64())],
    { padded: true },
  );

  const Acct = b.account('hardening:acct', {
    id: b.u64(),
    flag: b.bool(),
    optFixed: b.fixedOption(b.u32()),
    en: PaddedEnum,
    title: b.str(),
    blob: b.byteList(),
    scores: b.map(b.u16(), b.str()),
    nested: b.taggedOption(b.option(b.u16())),
  });

  it('matches getSizeFromValue and codec.write (dirty non-zero offset buffer) bit-for-bit with encode', () => {
    const sample = {
      id: 42n,
      flag: true,
      optFixed: null,
      en: { __kind: 'Small' as const, value: 9 },
      title: 'a\u00e9\u4e2d\u{1F680}', // 1 + 2 + 3 + 4 = 10 UTF-8 bytes
      blob: new Uint8Array([1, 2, 3]),
      scores: [
        [20, 'twenty'],
        [10, 'ten'],
      ] as const,
      nested: { __option: 'Some' as const, value: 7 },
    };

    const encoded = Acct.encode(sample);
    assert.equal(Acct.codec.getSizeFromValue(sample), encoded.length);

    // Write at non-zero byteOffset into a dirty 0xFF buffer; FixedOption None & PaddedEnum padding must be zeroed.
    const backing = new Uint8Array(encoded.length + 64).fill(0xff);
    const sub = backing.subarray(13);
    const end = Acct.codec.write(sample, sub, 5);
    assert.equal(end, 5 + encoded.length);
    assert.deepEqual(Array.from(sub.subarray(5, end)), Array.from(encoded));

    // Decoded output round-trips identically (including 4-byte emoji UTF-8 & sorted map entries).
    const decoded = Acct.decode(sub.subarray(5, end));
    assert.equal(decoded.title, sample.title);
    assert.equal(decoded.optFixed, null);
    assert.deepEqual(decoded.en, sample.en);
    assert.deepEqual(decoded.scores, [
      [10, 'ten'],
      [20, 'twenty'],
    ]);
  });

  it('encodes one-shot generator iterables cleanly in two-pass walkEncode', () => {
    function* gen(): Generator<[number, string]> {
      yield [3, 'three'];
      yield [1, 'one'];
      yield [2, 'two'];
    }
    const schema = b.map(b.u16(), b.str());
    const bytes = encodeValue(schema, gen());
    assert.deepEqual(decodeValue(schema, bytes), [
      [1, 'one'],
      [2, 'two'],
      [3, 'three'],
    ]);
  });

  it('rejects prototype-inherited properties via Object.hasOwn on structs, enums, and tagged options', () => {
    const S = b.struct({ a: b.u32() });
    const inheritedStruct = Object.create({ a: 123 });
    assert.throws(
      () => encodeValue(S, inheritedStruct),
      (err: unknown) => isBlubberError(err, 'InvalidSchema'),
    );

    const inheritedEnum = Object.create({ __kind: 'Empty' });
    assert.throws(
      () => encodeValue(PaddedEnum, inheritedEnum),
      (err: unknown) => isBlubberError(err, 'InvalidTag'),
    );

    const TOpt = b.taggedOption(b.u32());
    const inheritedOpt = Object.create({ __option: 'Some', value: 5 });
    assert.throws(
      () => encodeValue(TOpt, inheritedOpt),
      (err: unknown) => isBlubberError(err, 'InvalidTag'),
    );
  });

  it('pinpoints exact first invalid UTF-8 byte offset across all RFC 3629 edge cases', () => {
    const cases: readonly [string, readonly number[], number][] = [
      ['overlong 2-byte C0 80', [0x61, 0xc0, 0x80], 1],
      ['overlong 2-byte C1 BF', [0xc1, 0xbf], 0],
      ['overlong 3-byte E0 80 80', [0x61, 0x62, 0xe0, 0x80, 0x80], 2],
      ['overlong 3-byte E0 9F BF', [0xe0, 0x9f, 0xbf], 0],
      ['UTF-16 surrogate ED A0 80', [0x61, 0xed, 0xa0, 0x80], 1],
      ['UTF-16 surrogate ED BF BF', [0xed, 0xbf, 0xbf], 0],
      ['overlong 4-byte F0 80 80 80', [0xf0, 0x80, 0x80, 0x80], 0],
      ['overlong 4-byte F0 8F BF BF', [0x61, 0xf0, 0x8f, 0xbf, 0xbf], 1],
      ['above U+10FFFF F4 90 80 80', [0xf4, 0x90, 0x80, 0x80], 0],
      ['invalid lead F5', [0x61, 0xf5, 0x80, 0x80, 0x80], 1],
      ['truncated 3-byte after valid 4-byte emoji', [0xf0, 0x9f, 0x9a, 0x80, 0xe2, 0x82], 4],
      ['stray continuation byte', [0xc3, 0xa9, 0x80], 2],
    ];

    for (const [label, bytes, expectedOffset] of cases) {
      assert.throws(
        () => decodeValue(b.str(), new Uint8Array(bytes)),
        (err: unknown) =>
          isBlubberError(err) && err.code === BlubberErrorCode.InvalidUtf8 && err.offset === expectedOffset,
        label,
      );
    }

    // Valid U+FFFD replacement char + 1/2/3/4-byte sequences decode cleanly.
    const valid = new Uint8Array([0x61, 0xc3, 0xa9, 0xef, 0xbf, 0xbd, 0xf0, 0x9f, 0x9a, 0x80]);
    assert.equal(decodeValue(b.str(), valid), 'a\u00e9\ufffd\u{1F680}');
  });

  it('snapshots input bytes so caller mutation cannot alias decoded values', () => {
    const raw = Acct.encode({
      id: 1n,
      flag: false,
      optFixed: 99,
      en: { __kind: 'Empty' },
      title: 'safe',
      blob: new Uint8Array([7, 8, 9]),
      scores: [],
      nested: { __option: 'None' },
    });
    const decoded = Acct.decode(raw);
    raw.fill(0);
    assert.deepEqual(Array.from(decoded.blob), [7, 8, 9]);
    assert.equal(decoded.title, 'safe');
  });
});
