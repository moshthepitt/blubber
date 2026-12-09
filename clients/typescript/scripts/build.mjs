import { execFileSync } from 'node:child_process';
import { rmSync } from 'node:fs';
import { build } from 'esbuild';

rmSync('dist', { recursive: true, force: true });

execFileSync(
  process.platform === 'win32' ? 'npx.cmd' : 'npx',
  ['tsc', '-p', 'tsconfig.build.json'],
  { stdio: 'inherit' },
);

const shared = {
  outdir: 'dist',
  format: 'esm',
  platform: 'neutral',
  target: 'es2022',
  minify: true,
  sourcemap: 'external',
  sourcesContent: true,
  charset: 'utf8',
  tsconfigRaw: { compilerOptions: { useDefineForClassFields: false } },
};

// Bundle core modules into dist/index.js (no cross-file import/export overhead,
// zero dual-BlubberError risk since ./kit and ./json import from ./index.js).
await build({
  ...shared,
  entryPoints: ['src/index.ts'],
  bundle: true,
  external: ['@noble/*', '@scure/*'],
});

// Emit optional subpaths as standalone ESM files referencing ./index.js.
await build({
  ...shared,
  entryPoints: ['src/kit.ts', 'src/json.ts'],
  bundle: false,
});
