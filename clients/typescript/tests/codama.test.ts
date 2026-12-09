import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import { renderVisitor } from '@codama/renderers-js';
import { address } from '@solana/kit';

const PKG_DIR = resolve(new URL('..', import.meta.url).pathname);
const DEMO_HEX_URL = new URL('../../../crates/blubber/tests/fixtures/demo.hex', import.meta.url);

function fromHex(hex: string): Uint8Array {
  const clean = hex.replace(/\s+/g, '');
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  return out;
}

describe('Tier 3: Live @codama/renderers-js hooked account recipe (Kit v8 plugin compatible)', () => {
  it('renders a hooked client with linkOverrides, passes tsc --noEmit (incl. program plugin), and decodes demo.hex', async () => {
    const workDir = mkdtempSync(join(tmpdir(), 'blubber-codama-'));
    try {
      // Standard Codama accountNode rewritten to definedTypeLinkNode + linkOverrides
      // (avoids @codama/renderers-js@3.0.0 program-plugin omission when using customAccountData).
      const rootNode = {
        kind: 'rootNode' as const,
        standard: 'codama' as const,
        version: '1.0.0' as const,
        program: {
          kind: 'programNode' as const,
          name: 'blubberDemo',
          publicKey: 'B1ubberDemo11111111111111111111111111111111',
          version: '0.3.1',
          accounts: [
            {
              kind: 'accountNode' as const,
              name: 'myAccount',
              data: { kind: 'definedTypeLinkNode' as const, name: 'myAccountData' },
              discriminators: [
                {
                  kind: 'constantDiscriminatorNode' as const,
                  offset: 0,
                  constant: {
                    kind: 'constantValueNode' as const,
                    type: { kind: 'bytesTypeNode' as const },
                    value: { kind: 'bytesValueNode' as const, encoding: 'base16' as const, data: '2ffd820243a58b8d' },
                  },
                },
              ],
            },
          ],
          instructions: [],
          definedTypes: [
            {
              kind: 'definedTypeNode' as const,
              name: 'myAccountData',
              type: { kind: 'bytesTypeNode' as const },
            },
          ],
          pdas: [],
          errors: [],
        },
        additionalPrograms: [],
      };

      const genDir = join(workDir, 'src', 'generated');
      const hookedDir = join(workDir, 'src', 'hooked');
      mkdirSync(hookedDir, { recursive: true });

      const visitor = renderVisitor(workDir, {
        formatCode: false,
        erasableSyntax: true,
        importExtension: 'ts',
        kitImportStrategy: 'rootOnly',
        linkOverrides: { definedTypes: { myAccountData: 'hooked' } },
      });
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      await visitor.visitRoot(rootNode as any);

      // Write the hooked Blubber schema delegating to blubber-client (including get*Codec).
      writeFileSync(
        join(hookedDir, 'index.ts'),
        `import { b, type Infer, type InferInput } from 'blubber-client';

export const MyAccountSchema = b.account('account:MyAccount', {
  authority: b.address(),
  counter: b.u64(),
  records: b.list(b.struct({ name: b.str(), tags: b.list(b.u32()) })),
  balances: b.map(b.address(), b.u64()),
  labels: b.map(b.u16(), b.str()),
  note: b.str(),
  attachment: b.byteList(),
  memo: b.option(b.str()),
  limits: b.fixedStruct({ enabled: b.bool(), limit: b.u16() }),
}).assertContract({ discriminatorHex: '2ffd820243a58b8d', minAccountLen: 92 });

export type MyAccountData = Infer<typeof MyAccountSchema>;
export type MyAccountDataArgs = InferInput<typeof MyAccountSchema>;
export const getMyAccountDataDecoder = () => MyAccountSchema.decoder;
export const getMyAccountDataEncoder = () => MyAccountSchema.encoder;
export const getMyAccountDataCodec = () => MyAccountSchema.codec;
`,
      );
      writeFileSync(join(workDir, 'package.json'), JSON.stringify({ type: 'module' }));
      mkdirSync(join(workDir, 'node_modules'), { recursive: true });
      symlinkSync(PKG_DIR, join(workDir, 'node_modules', 'blubber-client'), 'dir');
      symlinkSync(join(PKG_DIR, 'node_modules', '@solana'), join(workDir, 'node_modules', '@solana'), 'dir');

      writeFileSync(
        join(workDir, 'tsconfig.json'),
        JSON.stringify(
          {
            compilerOptions: {
              target: 'ES2022',
              module: 'NodeNext',
              moduleResolution: 'NodeNext',
              strict: true,
              erasableSyntaxOnly: true,
              allowImportingTsExtensions: true,
              noEmit: true,
              skipLibCheck: true,
              typeRoots: [join(PKG_DIR, 'node_modules', '@types')],
            },
            include: ['src/**/*.ts'],
          },
          null,
          2,
        ),
      );

      const tscBin = join(PKG_DIR, 'node_modules', '.bin', 'tsc');
      try {
        execFileSync(tscBin, ['--noEmit', '-p', join(workDir, 'tsconfig.json')], {
          cwd: workDir,
          encoding: 'utf8',
          stdio: 'pipe',
        });
      } catch (err) {
        const e = err as { stdout?: string; stderr?: string };
        throw new Error(`tsc --noEmit failed on Codama output:\n${e.stdout ?? ''}\n${e.stderr ?? ''}`);
      }

      const generatedAccountMod = (await import(
        pathToFileURL(join(genDir, 'accounts', 'myAccount.ts')).href
      )) as {
        decodeMyAccount: (encoded: {
          address: ReturnType<typeof address>;
          data: Uint8Array;
          executable: boolean;
          lamports: bigint;
          programAddress: ReturnType<typeof address>;
          space: bigint;
        }) => { data: Record<string, unknown> };
      };

      const demoBytes = fromHex(readFileSync(DEMO_HEX_URL, 'utf8'));
      const decoded = generatedAccountMod.decodeMyAccount({
        address: address('11111111111111111111111111111111'),
        data: demoBytes,
        executable: false,
        lamports: 1_000_000n,
        programAddress: address('B1ubberDemo11111111111111111111111111111111'),
        space: BigInt(demoBytes.length),
      });

      assert.equal(decoded.data.counter, 1n);
      assert.equal(decoded.data.note, 'ok');
      assert.deepEqual(decoded.data.records, [{ name: 'A', tags: [7, 9] }]);
      assert.deepEqual(decoded.data.labels, [
        [1, 'x'],
        [256, ''],
      ]);
      assert.equal(decoded.data.memo, 'm');
      assert.deepEqual(decoded.data.limits, { enabled: true, limit: 2 });
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  });
});
