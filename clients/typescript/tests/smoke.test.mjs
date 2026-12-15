import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { describe, it } from 'node:test';
import { gzipSync } from 'node:zlib';

const DIST_DIR = new URL('../dist/', import.meta.url);
const require = createRequire(import.meta.url);

describe('Package smoke, bundle size, and runtime hygiene', () => {
  it('keeps core dist/ gzipped size strictly under 8 KB and optional subpaths compact', () => {
    const coreFiles = readdirSync(DIST_DIR)
      .filter((f) => f.endsWith('.js') && f !== 'kit.js' && f !== 'json.js' && f !== 'view.js')
      .sort();
    assert.ok(coreFiles.length >= 1, `expected core dist files, found ${coreFiles.join(', ')}`);
    const combined = Buffer.concat(coreFiles.map((f) => readFileSync(new URL(f, DIST_DIR))));
    const gzBytes = gzipSync(combined, { level: 9 }).length;
    assert.ok(
      gzBytes < 8192,
      `core dist/ gzipped size ${gzBytes} B exceeds 8192 B budget (${coreFiles.join(', ')})`,
    );

    const kitGz = gzipSync(readFileSync(new URL('kit.js', DIST_DIR)), { level: 9 }).length;
    assert.ok(kitGz < 2048, `kit.js gzipped size ${kitGz} B exceeds 2048 B budget`);

    const jsonGz = gzipSync(readFileSync(new URL('json.js', DIST_DIR)), { level: 9 }).length;
    assert.ok(jsonGz < 2560, `json.js gzipped size ${jsonGz} B exceeds 2560 B budget`);

    const viewGz = gzipSync(readFileSync(new URL('view.js', DIST_DIR)), { level: 9 }).length;
    assert.ok(viewGz < 3072, `view.js gzipped size ${viewGz} B exceeds 3072 B budget`);
  });

  it('ships JSDoc in .d.ts files and zero dangling .d.ts.map files', () => {
    const allFiles = readdirSync(DIST_DIR);
    assert.deepEqual(
      allFiles.filter((f) => f.endsWith('.d.ts.map')),
      [],
      'dist/ must not ship dangling .d.ts.map files',
    );
    const indexDts = readFileSync(new URL('index.d.ts', DIST_DIR), 'utf8');
    const kitDts = readFileSync(new URL('kit.d.ts', DIST_DIR), 'utf8');
    const accountDts = readFileSync(new URL('account.d.ts', DIST_DIR), 'utf8');
    assert.match(indexDts, /\/\*\*/, 'dist/index.d.ts must preserve JSDoc comments');
    assert.match(kitDts, /\/\*\*/, 'dist/kit.d.ts must preserve JSDoc comments');
    assert.match(accountDts, /\/\*\*/, 'dist/account.d.ts must preserve JSDoc comments');
    assert.equal(/_out\?:|_in\?:/.test(accountDts), false, 'dist/account.d.ts must not leak _out/_in fields');
  });

  it('contains zero node:* imports or Buffer references in dist/', () => {
    const jsFiles = readdirSync(DIST_DIR).filter((f) => f.endsWith('.js'));
    for (const file of jsFiles) {
      const src = readFileSync(new URL(file, DIST_DIR), 'utf8');
      assert.equal(/\bnode:/.test(src), false, `${file} must not import node:* builtins`);
      assert.equal(/\bBuffer\b/.test(src), false, `${file} must not reference Node Buffer`);
    }
  });

  it('loads cleanly via both ESM import() and CJS createRequire() across all subpaths', async () => {
    const esm = await import('blubber-client');
    const cjs = require('blubber-client');
    assert.equal(typeof esm.b.account, 'function');
    assert.equal(typeof cjs.b.account, 'function');
    assert.equal(esm.BlubberErrorCode.InvalidPadding, 0xb121);
    assert.equal(cjs.BlubberErrorCode.InvalidPadding, 0xb121);

    const esmKit = await import('blubber-client/kit');
    const cjsKit = require('blubber-client/kit');
    assert.equal(typeof esmKit.fetchBlubberAccount, 'function');
    assert.equal(typeof cjsKit.fetchBlubberAccount, 'function');
    assert.equal(typeof esmKit.decodeBlubberAccount, 'function');
    assert.equal(typeof esmKit.fetchProgramBlubberFixedPrefixes, 'function');

    const esmJson = await import('blubber-client/json');
    const cjsJson = require('blubber-client/json');
    assert.equal(typeof esmJson.toJsonValue, 'function');
    assert.equal(typeof cjsJson.fromJsonValue, 'function');

    const esmView = await import('blubber-client/view');
    const cjsView = require('blubber-client/view');
    assert.equal(typeof esmView.viewAccount, 'function');
    assert.equal(typeof cjsView.viewValue, 'function');
  });

  it('bundles cleanly for browser platform via esbuild with zero Node polyfills', async () => {
    const { build } = await import('esbuild');
    const result = await build({
      stdin: {
        contents: `export * from './dist/index.js'; export { toJsonValue, fromJsonValue } from './dist/json.js';`,
        resolveDir: new URL('..', import.meta.url).pathname,
      },
      bundle: true,
      format: 'esm',
      platform: 'browser',
      target: 'es2024',
      minify: true,
      write: false,
    });
    assert.equal(result.outputFiles.length, 1);
    const out = result.outputFiles[0].contents;
    const browserGz = gzipSync(out, { level: 9 }).length;
    assert.ok(browserGz < 16384, `full browser bundle (with deps + json) ${browserGz} B exceeds 16 KB`);
  });

  it('decodes sliced Buffer with non-zero byteOffset identically to zero-offset Uint8Array', async () => {
    const { b } = await import('blubber-client');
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
