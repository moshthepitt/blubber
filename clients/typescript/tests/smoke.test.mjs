import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { describe, it } from 'node:test';
import { gzipSync } from 'node:zlib';

const DIST_DIR = new URL('../dist/', import.meta.url);
const require = createRequire(import.meta.url);

describe('Package smoke, bundle size, and runtime hygiene', () => {
  it('keeps core dist/ gzipped size strictly under 8 KB', () => {
    const coreFiles = readdirSync(DIST_DIR)
      .filter((f) => f.endsWith('.js') && f !== 'kit.js')
      .sort();
    assert.ok(coreFiles.length >= 6, `expected core dist files, found ${coreFiles.join(', ')}`);
    const combined = Buffer.concat(coreFiles.map((f) => readFileSync(new URL(f, DIST_DIR))));
    const gzBytes = gzipSync(combined, { level: 9 }).length;
    assert.ok(
      gzBytes < 8192,
      `core dist/ gzipped size ${gzBytes} B exceeds 8192 B budget (${coreFiles.join(', ')})`,
    );
  });

  it('contains zero node:* imports or Buffer references in dist/', () => {
    const jsFiles = readdirSync(DIST_DIR).filter((f) => f.endsWith('.js'));
    for (const file of jsFiles) {
      const src = readFileSync(new URL(file, DIST_DIR), 'utf8');
      assert.equal(/\bnode:/.test(src), false, `${file} must not import node:* builtins`);
      assert.equal(/\bBuffer\b/.test(src), false, `${file} must not reference Node Buffer`);
    }
  });

  it('loads cleanly via both ESM import() and CJS createRequire()', async () => {
    const esm = await import('@blubber/client');
    const cjs = require('@blubber/client');
    assert.equal(typeof esm.b.account, 'function');
    assert.equal(typeof cjs.b.account, 'function');
    assert.equal(esm.BlubberErrorCode.InvalidPadding, 0xb121);
    assert.equal(cjs.BlubberErrorCode.InvalidPadding, 0xb121);

    const esmKit = await import('@blubber/client/kit');
    const cjsKit = require('@blubber/client/kit');
    assert.equal(typeof esmKit.fetchBlubberAccount, 'function');
    assert.equal(typeof cjsKit.fetchBlubberAccount, 'function');
  });

  it('decodes sliced Buffer with non-zero byteOffset identically to zero-offset Uint8Array', async () => {
    const { b } = await import('@blubber/client');
    const Acct = b.account('smoke:offset', {
      a: b.u64(),
      f: b.f64(),
      note: b.str(),
      tag: b.bytes(3),
    });
    const value = { a: 0x0102030405060708n, f: -12.5, note: 'hello 🦀', tag: new Uint8Array([7, 8, 9]) };
    const encoded = Acct.encode(value);
    const padded = Buffer.concat([Buffer.from([0xde, 0xad, 0xbe]), Buffer.from(encoded), Buffer.from([0xef])]);
    const sliced = padded.subarray(3, 3 + encoded.length);
    assert.ok(sliced.byteOffset >= 3, 'test requires non-zero byteOffset');
    assert.deepEqual(Acct.decode(sliced), value);
    assert.deepEqual(Acct.decoder.decode(sliced), value);
  });
});
