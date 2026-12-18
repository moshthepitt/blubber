import { execFileSync } from 'node:child_process';
import { readFileSync, rmSync } from 'node:fs';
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
  target: 'es2024',
  minify: true,
  sourcemap: 'external',
  sourcesContent: true,
  charset: 'utf8',
  tsconfigRaw: { compilerOptions: { useDefineForClassFields: false } },
};

const errorsSrc = readFileSync('src/errors.ts', 'utf8');
const errorNamesMatch = errorsSrc.match(/const ERROR_NAMES\s*=\s*'([^']+)'\.split\(/);
if (!errorNamesMatch) throw new Error('Failed to parse ERROR_NAMES from src/errors.ts');
const ERROR_KINDS = errorNamesMatch[1].split(' ');
const KIND_INDEX = new Map(ERROR_KINDS.map((k, i) => [k, i + 1]).filter(([k]) => k));
const KIND_RE = new RegExp(`'(${ERROR_KINDS.filter(Boolean).join('|')})'`, 'g');

// Fold internal BlubberErrorKind string literals in core modules to their 1..34 ErrorKind
// discriminant while keeping full symbolic BlubberErrorKind names in source and runtime errors.
const foldErrorKinds = {
  name: 'fold-error-kinds',
  setup(b) {
    b.onLoad({ filter: /\/src\/(wire|codec-primitives|schema|account|descriptor|view)\.ts$/ }, ({ path }) => ({
      contents: readFileSync(path, 'utf8').replace(KIND_RE, (m, k) => String(KIND_INDEX.get(k) ?? m)),
      loader: 'ts',
    }));
  },
};

// Bundle core modules into dist/index.js (no cross-file import/export overhead,
// zero dual-BlubberError risk since ./kit and ./json import from ./index.js).
await build({
  ...shared,
  entryPoints: ['src/index.ts'],
  bundle: true,
  external: ['@noble/*', '@scure/*'],
  plugins: [foldErrorKinds],
});

// Emit optional subpaths as standalone ESM files referencing ./index.js.
await build({
  ...shared,
  entryPoints: ['src/kit.ts', 'src/json.ts', 'src/view.ts'],
  bundle: false,
  plugins: [foldErrorKinds],
});
