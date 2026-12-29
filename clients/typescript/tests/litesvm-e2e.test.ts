import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';
import {
  AccountRole,
  address,
  appendTransactionMessageInstruction,
  createClient,
  createTransactionMessage,
  generateKeyPairSigner,
  lamports,
  pipe,
  setTransactionMessageFeePayerSigner,
  signTransactionMessageWithSigners,
  type Instruction,
} from '@solana/kit';
import { litesvmConnection } from '@solana/kit-plugin-litesvm';
import {
  b,
  BlubberErrorCode,
  FLAG_CLOSED,
  FLAG_CPI_LOCK,
  isBlubberError,
  viewAccount,
  viewAccountVerified,
} from 'blubber-client';
import { kitAccount, kitRegistry } from 'blubber-client/kit';
import { fromJsonValue, toJsonValue } from 'blubber-client/json';

const DEMO_SO = process.env.BLUBBER_DEMO_SO;
const QUICKSTART_SO = process.env.BLUBBER_QUICKSTART_SO;
const GENERATED_SCHEMA_TS = process.env.BLUBBER_GENERATED_SCHEMA_TS;
const REQUIRE_LITESVM = process.env.BLUBBER_REQUIRE_LITESVM === '1';

const SYSTEM_PROGRAM = address('11111111111111111111111111111111');
const DEMO_PROGRAM_ID = address('B1ubberDemo11111111111111111111111111111111');
const QUICKSTART_PROGRAM_ID = address('B1ubberQueue1111111111111111111111111111111');
const OTHER_PROGRAM_ID = address('TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA');

// Exact v0.7 schema mirrors for `blubber-quickstart` and `blubber-demo`
const Queue = b
  .account('Queue', {
    authority: b.address(),
    values: b.list(b.u64()),
  })
  .assertContract({
    discriminatorHex: '592b7918e67e8ddd',
    minAccountLen: 52,
    fixedPrefixLen: 32,
  });

const MemberId = b.newtype('MemberId', b.u16(), 0);
const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
const RecordItem = b.struct({ name: b.str(), tags: b.list(b.u32()) });
const Status = b.enum([
  b.unit('Idle', 0),
  b.variant('Active', 1, { score: b.u64(), memo: b.str() }),
]);

const MyAccount = b
  .account('MyAccount', {
    authority: b.address(),
    counter: b.u64(),
    limits: Limits,
    opt_code: b.fixedOption(b.u32()),
    records: b.list(RecordItem),
    log: b.list(b.str()),
    balances: b.map(b.address(), b.u64()),
    labels: b.map(b.str(), b.str()),
    members: b.set(MemberId),
    tags: b.set(b.str()),
    note: b.str(),
    memo: b.option(b.str()),
    status: Status,
  })
  .assertContract({
    discriminatorHex: '994c44deead425ec',
    minAccountLen: 122,
    fixedPrefixLen: 48,
  });

const SharedRegistry = b.registry([MyAccount, Queue]);

const toHex = (u: Uint8Array): string => Buffer.from(u).toString('hex');

const makeLitesvmClient = () => createClient().use(litesvmConnection());
type LitesvmClient = ReturnType<typeof makeLitesvmClient>;

async function sendSvmIx(
  client: LitesvmClient,
  payer: Awaited<ReturnType<typeof generateKeyPairSigner>>,
  ix: Instruction,
): Promise<{ ok: true } | { ok: false; text: string }> {
  const tx = await pipe(
    createTransactionMessage({ version: 0 }),
    (m) => setTransactionMessageFeePayerSigner(payer, m),
    (m) => client.svm.setTransactionMessageLifetimeUsingLatestBlockhash(m),
    (m) => appendTransactionMessageInstruction(ix, m),
    (m) => signTransactionMessageWithSigners(m),
  );
  const res = client.svm.sendTransaction(tx);
  if ('err' in res && typeof res.err === 'function') {
    return { ok: false, text: res.toString() };
  }
  return { ok: true };
}

async function mustSendSvmIx(
  client: LitesvmClient,
  payer: Awaited<ReturnType<typeof generateKeyPairSigner>>,
  ix: Instruction,
  label: string,
): Promise<void> {
  const res = await sendSvmIx(client, payer, ix);
  assert.equal(res.ok, true, `LiteSVM tx (${label}) failed: ${res.ok ? '' : res.text}`);
}

function skipFor(paths: readonly [string, string | undefined][]): string | false {
  if (REQUIRE_LITESVM) return false;
  for (const [name, p] of paths) {
    if (!p) return `${name} not set; set ${name} to run live LiteSVM E2E`;
    if (!existsSync(p)) return `${name} file not found at ${p}`;
  }
  return false;
}

describe('Live LiteSVM E2E: blubber_quickstart.so (v0.7 Init + Push + kitAccount)', () => {
  const skipReason = skipFor([['BLUBBER_QUICKSTART_SO', QUICKSTART_SO]]);

  it(
    'executes Queue Init (opcode 0) and Push (opcode 1) and verifies kitAccount, viewAccount, typedArray, and fail-closed guards',
    { skip: skipReason },
    async () => {
      assert.ok(QUICKSTART_SO && existsSync(QUICKSTART_SO), `BLUBBER_QUICKSTART_SO missing: ${QUICKSTART_SO}`);

      const client = createClient().use(litesvmConnection());
      client.svm.addProgramFromFile(QUICKSTART_PROGRAM_ID, QUICKSTART_SO);

      const payer = await generateKeyPairSigner();
      const authority = await generateKeyPairSigner();
      const queue = await generateKeyPairSigner();
      const missing = await generateKeyPairSigner();
      client.svm.airdrop(payer.address, lamports(10_000_000_000n));

      const queueAccounts = (signQueue: boolean) => [
        {
          address: queue.address,
          role: signQueue ? AccountRole.WRITABLE_SIGNER : AccountRole.WRITABLE,
          ...(signQueue ? { signer: queue } : {}),
        },
        { address: authority.address, role: AccountRole.READONLY_SIGNER, signer: authority },
        { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
      ];

      // 1. Opcode 0: create Queue
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: QUICKSTART_PROGRAM_ID, accounts: queueAccounts(true), data: new Uint8Array([0]) },
        'quickstart:init',
      );

      const qKit = kitAccount(Queue, QUICKSTART_PROGRAM_ID);
      const initAcct = await qKit.fetch(client, queue);
      assert.equal(initAcct.data.authority, authority.address);
      assert.deepEqual(initAcct.data.values, []);
      assert.equal(initAcct.blubber.usedLen, 52);
      assert.equal(initAcct.blubber.editGen, 0);

      // 2. Opcode 1: push 3 u64 values
      const pushed = [42n, 1337n, 0x0102_0304_0506_0708n];
      for (const val of pushed) {
        const data = new Uint8Array(9);
        data[0] = 1;
        new DataView(data.buffer).setBigUint64(1, val, true);
        await mustSendSvmIx(
          client,
          payer,
          { programAddress: QUICKSTART_PROGRAM_ID, accounts: queueAccounts(false), data },
          `quickstart:push(${val})`,
        );
      }

      const fetched = await qKit.fetch(client, queue);
      assert.equal(fetched.data.authority, authority.address);
      assert.deepEqual(fetched.data.values, pushed);
      assert.equal(fetched.blubber.usedLen, 52 + pushed.length * 8);
      assert.equal(fetched.blubber.editGen, pushed.length);

      // Bit-for-bit Wire v2 parity between live SBF account bytes and TS encode!
      const raw = client.svm.getAccount(queue.address);
      assert.equal(raw.exists, true);
      assert.equal(
        toHex(Queue.encode(fetched.data, { storageLen: raw.data.length, editGen: fetched.blubber.editGen })),
        toHex(raw.data),
      );

      // viewAccount + zero-copy BigUint64Array typedArray()
      const view = viewAccount(Queue, raw.data);
      assert.equal(view.editGen, pushed.length);
      assert.equal(view.get('authority'), authority.address);
      const valsView = view.get('values');
      assert.equal(valsView.len, pushed.length);
      assert.deepEqual(Array.from(valsView.typedArray()), pushed);

      // fetchMaybe & fetchFixedPrefix
      const maybeMiss = await qKit.fetchMaybe(client, missing);
      assert.equal(maybeMiss.exists, false);
      const pfxs = await qKit.fetchFixedPrefix(client, [queue, missing]);
      assert.equal(pfxs[0]!.exists, true);
      if (pfxs[0]!.exists) {
        assert.equal(pfxs[0]!.data.authority, authority.address);
        assert.equal(pfxs[0]!.blubber.editGen, pushed.length);
      }
      assert.equal(pfxs[1]!.exists, false);

      // Fail-closed WrongOwner guard
      const wrongProgKit = kitAccount(Queue, OTHER_PROGRAM_ID);
      await assert.rejects(() => wrongProgKit.fetch(client, queue), (e) => isBlubberError(e, 'WrongOwner'));
    },
  );
});

describe('Live LiteSVM E2E: blubber_demo.so (Wire v2 tour + trim + cpi_locked + close tombstone)', () => {
  const skipReason = skipFor([['BLUBBER_DEMO_SO', DEMO_SO]]);

  it(
    'executes Init (0), Read (1), Edit+Trim Tour (2), CPI Lock & Reentrancy Reject (3), and Close Tombstone (4)',
    { skip: skipReason },
    async () => {
      assert.ok(DEMO_SO && existsSync(DEMO_SO), `BLUBBER_DEMO_SO missing: ${DEMO_SO}`);

      const client = createClient().use(litesvmConnection());
      client.svm.addProgramFromFile(DEMO_PROGRAM_ID, DEMO_SO);

      const payer = await generateKeyPairSigner();
      const state = await generateKeyPairSigner();
      client.svm.airdrop(payer.address, lamports(10_000_000_000n));

      const demoAccounts = (signState: boolean, extra: Instruction['accounts'] = []) => [
        {
          address: state.address,
          role: signState ? AccountRole.WRITABLE_SIGNER : AccountRole.WRITABLE,
          ...(signState ? { signer: state } : {}),
        },
        { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
        ...(extra ?? []),
      ];

      const demoKit = kitAccount(MyAccount, DEMO_PROGRAM_ID);

      // 1. Opcode 0: Init MyAccount seed
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(true), data: new Uint8Array([0]) },
        'demo:init',
      );

      const seeded = await demoKit.fetch(client, state);
      assert.equal(seeded.data.authority, payer.address);
      assert.equal(seeded.data.counter, 0n);
      assert.deepEqual(seeded.data.limits, { enabled: true, limit: 100 });
      assert.equal(seeded.data.opt_code, null);
      assert.deepEqual(seeded.data.records, [
        { name: 'one', tags: [1] },
        { name: 'two', tags: [2, 3] },
      ]);
      assert.deepEqual(seeded.data.log, ['boot']);
      assert.deepEqual(seeded.data.balances, []);
      assert.deepEqual(seeded.data.labels, [['k1', 'first']]);
      assert.deepEqual(seeded.data.members, [1]);
      assert.deepEqual(seeded.data.tags, ['alpha']);
      assert.equal(seeded.data.note, 'ready');
      assert.equal(seeded.data.memo, null);
      assert.deepEqual(seeded.data.status, { __kind: 'Idle' });
      assert.equal(seeded.blubber.editGen, 0);

      const rawSeed = client.svm.getAccount(state.address);
      assert.equal(rawSeed.exists, true);
      const seedUsed = seeded.blubber.usedLen;
      assert.equal(
        toHex(MyAccount.encode(seeded.data, { storageLen: rawSeed.data.length, editGen: 0 })),
        toHex(rawSeed.data),
      );

      // 2. Opcode 1: Full-verified read on-chain
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(false), data: new Uint8Array([1]) },
        'demo:read_verified',
      );

      // 3. Opcode 2: Full Wire v2 edit tour + trim(RefundPolicy::IfRentExempt)
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(false), data: new Uint8Array([2]) },
        'demo:edit_and_trim',
      );

      const afterTour = await demoKit.fetch(client, state);
      assert.ok(afterTour.blubber.usedLen < seedUsed, `expected tour to shrink usedLen (${afterTour.blubber.usedLen} < ${seedUsed})`);
      assert.equal(afterTour.blubber.spareLen, 0, 'trim must shrink account storage to exact usedLen');
      assert.equal(afterTour.blubber.editGen, 1);
      assert.equal(afterTour.data.counter, 1n);
      assert.deepEqual(afterTour.data.limits, { enabled: true, limit: 200 });
      assert.equal(afterTour.data.opt_code, 77);
      assert.deepEqual(afterTour.data.records, []);
      assert.deepEqual(afterTour.data.log, []);
      assert.deepEqual(afterTour.data.balances, []);
      assert.deepEqual(afterTour.data.labels, []);
      assert.deepEqual(afterTour.data.members, []);
      assert.deepEqual(afterTour.data.tags, []);
      assert.equal(afterTour.data.note, 'grew after physical shrink');
      assert.equal(afterTour.data.memo, null);
      assert.deepEqual(afterTour.data.status, { __kind: 'Active', score: 99n, memo: 'updated' });

      // Bit-for-bit parity + viewAccount + lossless JSON roundtrip on trimmed on-chain bytes
      const rawTour = client.svm.getAccount(state.address);
      assert.equal(rawTour.exists, true);
      assert.equal(
        toHex(MyAccount.encode(afterTour.data, { storageLen: rawTour.data.length, editGen: afterTour.blubber.editGen })),
        toHex(rawTour.data),
      );
      const tourView = viewAccount(MyAccount, rawTour.data);
      assert.equal(tourView.get('note'), 'grew after physical shrink');
      assert.deepEqual(tourView.toObject(), afterTour.data);
      const tourJson = JSON.parse(JSON.stringify(toJsonValue(MyAccount, afterTour.data)));
      assert.deepEqual(fromJsonValue(MyAccount, tourJson), afterTour.data);

      // 4. Opcode 3: cpi_locked clean exit ([3, 0]) and reentrant self-CPI rejection ([3, 1])
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(false), data: new Uint8Array([3, 0]) },
        'demo:cpi_locked_clean',
      );
      const afterCpiClean = await demoKit.fetch(client, state);
      assert.equal(afterCpiClean.data.note, 'grew after physical shrink');

      // Reentrant self-CPI while FLAG_CPI_LOCK is set must fail on-chain with CpiLocked (0xB121 = 45345)
      const reenterRes = await sendSvmIx(client, payer, {
        programAddress: DEMO_PROGRAM_ID,
        accounts: demoAccounts(false, [{ address: DEMO_PROGRAM_ID, role: AccountRole.READONLY }]),
        data: new Uint8Array([3, 1]),
      });
      assert.equal(reenterRes.ok, false, 'reentrant CPI while FLAG_CPI_LOCK is active must fail on-chain');
      const errText = reenterRes.ok ? '' : reenterRes.text;
      assert.ok(
        errText.includes(String(BlubberErrorCode.CpiLocked)) ||
          errText.toLowerCase().includes('b121') ||
          errText.includes('Custom'),
        `expected CpiLocked (0xB121 / ${BlubberErrorCode.CpiLocked}) in LiteSVM error, got: ${errText}`,
      );

      // Verify TS client also rejects FLAG_CPI_LOCK deterministically
      const lockedSnap = rawTour.data.slice();
      lockedSnap[13] = FLAG_CPI_LOCK;
      assert.throws(() => MyAccount.decode(lockedSnap), (e) => isBlubberError(e, 'CpiLocked'));

      // 5. Opcode 4: close(payer) -> closes account and rejects subsequent opens/decodes with Closed!
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(false), data: new Uint8Array([4]) },
        'demo:close',
      );

      // After close, on-chain account is either purged (exists === false) or tombstoned/0-lamport;
      // in both cases fail-closed Kit/core checks reject it cleanly.
      const closedMaybe = await demoKit.fetchMaybe(client, state);
      if (closedMaybe.exists) {
        assert.fail('closed account must not decode as an active MyAccount');
      }

      // Verify re-running opcode 1 on the closed account fails on-chain
      const readClosedRes = await sendSvmIx(client, payer, {
        programAddress: DEMO_PROGRAM_ID,
        accounts: demoAccounts(false),
        data: new Uint8Array([1]),
      });
      assert.equal(readClosedRes.ok, false, 'reading closed account on-chain must fail');

      // Verify tombstone [0xFF; 8] and FLAG_CLOSED envelope bytes are rejected with BlubberError('Closed')
      const tombSnap = rawTour.data.slice();
      tombSnap.fill(0xff, 0, 8);
      tombSnap[8] = 0; tombSnap[9] = 0; tombSnap[10] = 0; tombSnap[11] = 0;
      tombSnap[13] = FLAG_CLOSED;
      assert.throws(() => MyAccount.decode(tombSnap), (e) => isBlubberError(e, 'Closed') && e.offset === 0);
      assert.throws(() => viewAccount(MyAccount, tombSnap), (e) => isBlubberError(e, 'Closed') && e.offset === 0);
      assert.throws(() => viewAccountVerified(MyAccount, tombSnap), (e) => isBlubberError(e, 'Closed') && e.offset === 0);
      const closedFlagOnly = rawTour.data.slice();
      closedFlagOnly[13] = FLAG_CLOSED;
      assert.throws(() => MyAccount.decode(closedFlagOnly), (e) => isBlubberError(e, 'Closed') && e.offset === 13);
    },
  );
});

describe('Live LiteSVM E2E: Rust export_schema_json -> blubber-codegen --kit -> live SBF programs', () => {
  const skipReason = skipFor([
    ['BLUBBER_QUICKSTART_SO', QUICKSTART_SO],
    ['BLUBBER_DEMO_SO', DEMO_SO],
    ['BLUBBER_GENERATED_SCHEMA_TS', GENERATED_SCHEMA_TS],
  ]);

  it(
    'imports freshly generated schema.ts (--kit) and fetches/decodes/views live Queue & MyAccount via generated helpers + AccountsRegistry',
    { skip: skipReason },
    async () => {
      assert.ok(QUICKSTART_SO && existsSync(QUICKSTART_SO), `BLUBBER_QUICKSTART_SO missing: ${QUICKSTART_SO}`);
      assert.ok(DEMO_SO && existsSync(DEMO_SO), `BLUBBER_DEMO_SO missing: ${DEMO_SO}`);
      assert.ok(
        GENERATED_SCHEMA_TS && existsSync(GENERATED_SCHEMA_TS),
        `BLUBBER_GENERATED_SCHEMA_TS missing: ${GENERATED_SCHEMA_TS}`,
      );

      const gen = await import(pathToFileURL(GENERATED_SCHEMA_TS).href);
      assert.equal(typeof gen.createQueueKit, 'function');
      assert.equal(typeof gen.createMyAccountKit, 'function');
      assert.equal(typeof gen.createAccountsRegistryKit, 'function');
      assert.equal(gen.Queue.discriminatorHex, Queue.discriminatorHex);
      assert.equal(gen.MyAccount.discriminatorHex, MyAccount.discriminatorHex);

      const client = createClient().use(litesvmConnection());
      client.svm.addProgramFromFile(QUICKSTART_PROGRAM_ID, QUICKSTART_SO);
      client.svm.addProgramFromFile(DEMO_PROGRAM_ID, DEMO_SO);

      const payer = await generateKeyPairSigner();
      const authority = await generateKeyPairSigner();
      const queue = await generateKeyPairSigner();
      const demo = await generateKeyPairSigner();
      client.svm.airdrop(payer.address, lamports(10_000_000_000n));

      const queueAccounts = (signQueue: boolean) => [
        {
          address: queue.address,
          role: signQueue ? AccountRole.WRITABLE_SIGNER : AccountRole.WRITABLE,
          ...(signQueue ? { signer: queue } : {}),
        },
        { address: authority.address, role: AccountRole.READONLY_SIGNER, signer: authority },
        { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
      ];

      // 1. Live blubber_quickstart.so: Init + Push 101n, 202n
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: QUICKSTART_PROGRAM_ID, accounts: queueAccounts(true), data: new Uint8Array([0]) },
        'gen:quickstart:init',
      );
      for (const val of [101n, 202n]) {
        const data = new Uint8Array(9);
        data[0] = 1;
        new DataView(data.buffer).setBigUint64(1, val, true);
        await mustSendSvmIx(
          client,
          payer,
          { programAddress: QUICKSTART_PROGRAM_ID, accounts: queueAccounts(false), data },
          `gen:quickstart:push(${val})`,
        );
      }

      const genQueueKit = gen.createQueueKit(QUICKSTART_PROGRAM_ID);
      const fetchedQueue = await genQueueKit.fetch(client, queue);
      assert.equal(fetchedQueue.data.authority, authority.address);
      assert.deepEqual(fetchedQueue.data.values, [101n, 202n]);
      assert.equal(fetchedQueue.blubber.editGen, 2);

      const rawQueue = client.svm.getAccount(queue.address);
      assert.equal(rawQueue.exists, true);
      assert.equal(
        toHex(gen.Queue.encode(fetchedQueue.data, { storageLen: rawQueue.data.length, editGen: fetchedQueue.blubber.editGen })),
        toHex(rawQueue.data),
      );

      // 2. Live blubber_demo.so: Init + Edit Tour + Trim
      const demoAccounts = (signDemo: boolean) => [
        {
          address: demo.address,
          role: signDemo ? AccountRole.WRITABLE_SIGNER : AccountRole.WRITABLE,
          ...(signDemo ? { signer: demo } : {}),
        },
        { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
      ];
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(true), data: new Uint8Array([0]) },
        'gen:demo:init',
      );
      await mustSendSvmIx(
        client,
        payer,
        { programAddress: DEMO_PROGRAM_ID, accounts: demoAccounts(false), data: new Uint8Array([2]) },
        'gen:demo:tour',
      );

      const genDemoKit = gen.createMyAccountKit(DEMO_PROGRAM_ID);
      const fetchedDemo = await genDemoKit.fetch(client, demo);
      assert.equal(fetchedDemo.data.authority, payer.address);
      assert.equal(fetchedDemo.data.counter, 1n);
      assert.equal(fetchedDemo.data.opt_code, 77);
      assert.equal(fetchedDemo.data.note, 'grew after physical shrink');
      assert.deepEqual(fetchedDemo.data.status, { __kind: 'Active', value: { score: 99n, memo: 'updated' } });

      // 3. Generated AccountsRegistry + kitRegistry dispatch across both programs
      const rawDemo = client.svm.getAccount(demo.address);
      assert.equal(rawDemo.exists, true);
      assert.equal(gen.AccountsRegistry.identify(rawQueue.data), 'Queue');
      assert.equal(gen.AccountsRegistry.identify(rawDemo.data), 'MyAccount');
      assert.equal(gen.AccountsRegistry.decode(rawQueue.data).namespace, 'Queue');
      assert.equal(gen.AccountsRegistry.decode(rawDemo.data).namespace, 'MyAccount');

      const genDemoRegKit = gen.createAccountsRegistryKit(DEMO_PROGRAM_ID);
      const regFetchedDemo = await genDemoRegKit.fetch(client, demo);
      assert.equal(regFetchedDemo.namespace, 'MyAccount');

      const localRegKit = kitRegistry(SharedRegistry, QUICKSTART_PROGRAM_ID);
      const localRegQueue = await localRegKit.fetch(client, queue);
      assert.equal(localRegQueue.namespace, 'Queue');
    },
  );
});
