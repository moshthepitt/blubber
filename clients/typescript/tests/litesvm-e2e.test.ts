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
import { b, isBlubberError } from 'blubber-client';
import {
  decodeBlubberAccount,
  decodeBlubberFixedPrefix,
  decodeBlubberRegistryAccount,
  fetchAllBlubberAccounts,
  fetchAllBlubberRegistryAccounts,
  fetchAllMaybeBlubberAccounts,
  fetchAllMaybeBlubberRegistryAccounts,
  fetchBlubberAccount,
  fetchMaybeBlubberAccount,
  fetchProgramBlubberAccounts,
  fetchProgramBlubberFixedPrefixes,
  fetchProgramBlubberRegistryAccounts,
} from 'blubber-client/kit';

const DEMO_SO = process.env.BLUBBER_DEMO_SO;
const QUICKSTART_SO = process.env.BLUBBER_QUICKSTART_SO;
const GENERATED_SCHEMA_TS = process.env.BLUBBER_GENERATED_SCHEMA_TS;
const REQUIRE_LITESVM = process.env.BLUBBER_REQUIRE_LITESVM === '1';
const SYSTEM_PROGRAM = address('11111111111111111111111111111111');
const DEMO_PROGRAM_ID = address('B1ubberDemo11111111111111111111111111111111');
const QUICKSTART_PROGRAM_ID = address('B1ubberQueue1111111111111111111111111111111');
const OTHER_PROGRAM_ID = address('TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA');

const Limits = b.fixedStruct({ enabled: b.bool(), limit: b.u16() });
const RecordItem = b.struct({ name: b.str(), tags: b.list(b.u32()) });
const MyAccount = b
  .account('account:MyAccount', {
    authority: b.address(),
    counter: b.u64(),
    records: b.list(RecordItem),
    balances: b.map(b.address(), b.u64()),
    labels: b.map(b.u16(), b.str()),
    note: b.str(),
    attachment: b.byteList(),
    memo: b.option(b.str()),
    limits: Limits,
  })
  .assertContract({ discriminatorHex: '2ffd820243a58b8d', minAccountLen: 92 });

const SecondaryAccount = b.account('account:Secondary', {
  owner: b.address(),
  version: b.u32(),
});

const DemoRegistry = b.registry([MyAccount, SecondaryAccount]);

describe('Tier 3: Live LiteSVM E2E against compiled blubber_demo.so', () => {
  const skipReason = REQUIRE_LITESVM
    ? false
    : !DEMO_SO
      ? 'BLUBBER_DEMO_SO not set; set BLUBBER_DEMO_SO=/path/to/blubber_demo.so to run live LiteSVM E2E'
      : !existsSync(DEMO_SO)
        ? `BLUBBER_DEMO_SO file not found at ${DEMO_SO}`
        : false;

  it('executes init (opcode 0) and edit tour (opcode 2), decodes via core + kit + prefix + registry, and enforces guards', { skip: skipReason }, async () => {
    assert.ok(DEMO_SO && existsSync(DEMO_SO), `BLUBBER_DEMO_SO missing: ${DEMO_SO}`);
    const client = createClient().use(litesvmConnection());
    client.svm.addProgramFromFile(DEMO_PROGRAM_ID, DEMO_SO!);

    const payer = await generateKeyPairSigner();
    const state = await generateKeyPairSigner();
    const state2 = await generateKeyPairSigner();
    const missing = await generateKeyPairSigner();

    client.svm.airdrop(payer.address, lamports(10_000_000_000n));

    const sendDemoIx = async (
      opcode: number,
      target: typeof state,
      signTarget: boolean,
    ): Promise<void> => {
      const ix: Instruction = {
        programAddress: DEMO_PROGRAM_ID,
        accounts: [
          {
            address: target.address,
            role: signTarget ? AccountRole.WRITABLE_SIGNER : AccountRole.WRITABLE,
            ...(signTarget ? { signer: target } : {}),
          },
          { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
          { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
        ],
        data: new Uint8Array([opcode]),
      };
      const tx = await pipe(
        createTransactionMessage({ version: 0 }),
        (m) => setTransactionMessageFeePayerSigner(payer, m),
        (m) => client.svm.setTransactionMessageLifetimeUsingLatestBlockhash(m),
        (m) => appendTransactionMessageInstruction(ix, m),
        (m) => signTransactionMessageWithSigners(m),
      );
      const res = client.svm.sendTransaction(tx);
      if ('err' in res && typeof res.err === 'function') {
        throw new Error(`LiteSVM tx (opcode ${opcode}) failed: ${res.toString()}`);
      }
    };

    // 1. Opcode 0: initialize MyAccount on-chain via real SBF program.
    await sendDemoIx(0, state, true);

    // Core decode directly from raw SVM account bytes.
    const rawInit = client.svm.getAccount(state.address);
    assert.equal(rawInit.exists, true);
    const coreInit = MyAccount.decodeEnvelope(rawInit.data);
    assert.equal(coreInit.data.authority, payer.address);
    assert.equal(coreInit.data.counter, 0n);
    assert.deepEqual(coreInit.data.records, [
      { name: 'one', tags: [1] },
      { name: 'two', tags: [2, 3] },
    ]);
    assert.deepEqual(coreInit.data.balances, []);
    assert.deepEqual(coreInit.data.labels, [[1, 'first']]);
    assert.equal(coreInit.data.note, 'ready');
    assert.deepEqual(coreInit.data.attachment, new Uint8Array([]));
    assert.equal(coreInit.data.memo, null);
    assert.deepEqual(coreInit.data.limits, { enabled: true, limit: 100 });
    assert.deepEqual(MyAccount.encode(coreInit.data), rawInit.data.subarray(0, coreInit.usedLen));

    // Sync decodeBlubberAccount + decodeBlubberFixedPrefix directly on LiteSVM's EncodedAccount!
    const syncFull = decodeBlubberAccount(rawInit, MyAccount, { programAddress: DEMO_PROGRAM_ID });
    assert.deepEqual(syncFull.data, coreInit.data);
    assert.equal(syncFull.blubber.usedLen, coreInit.usedLen);

    const syncMissing = decodeBlubberAccount(
      { address: missing.address, exists: false } as const,
      MyAccount,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(syncMissing.exists, false);

    const slicedEncoded = {
      ...rawInit,
      data: rawInit.data.subarray(0, MyAccount.fixedPrefixLen),
    };
    const syncPrefix = decodeBlubberFixedPrefix(slicedEncoded, MyAccount, { programAddress: DEMO_PROGRAM_ID });
    assert.equal(syncPrefix.data.authority, payer.address);
    assert.equal(syncPrefix.data.counter, 0n);
    assert.deepEqual(syncPrefix.data.limits, { enabled: true, limit: 100 });
    assert.equal(syncPrefix.blubber.storageLen, coreInit.storageLen);
    assert.equal(syncPrefix.blubber.spareLen, coreInit.spareLen);

    // Kit decode accepting ClientWithRpc (`client`) + HasAddress (`state`)!
    const kitInit = await fetchBlubberAccount(client, state, MyAccount, {
      programAddress: DEMO_PROGRAM_ID,
    });
    assert.equal(kitInit.address, state.address);
    assert.equal(kitInit.programAddress, DEMO_PROGRAM_ID);
    assert.deepEqual(kitInit.data, coreInit.data);
    assert.equal(kitInit.blubber.usedLen, coreInit.usedLen);
    assert.equal(kitInit.blubber.storageLen, coreInit.storageLen);
    assert.equal(kitInit.blubber.spareLen, coreInit.spareLen);

    // 2. Opcode 2: run the full Format-1 edit tour on-chain (grow, shrink, spare bytes).
    await sendDemoIx(2, state, false);

    const kitEdited = await fetchBlubberAccount(client.rpc, state.address, MyAccount, {
      programAddress: DEMO_PROGRAM_ID,
    });
    assert.equal(kitEdited.data.authority, payer.address);
    assert.equal(kitEdited.data.counter, 1n);
    assert.deepEqual(kitEdited.data.records, []);
    assert.deepEqual(kitEdited.data.balances, []);
    assert.deepEqual(kitEdited.data.labels, []);
    assert.equal(kitEdited.data.note, 'grew after physical shrink');
    assert.deepEqual(kitEdited.data.attachment, new Uint8Array([]));
    assert.equal(kitEdited.data.memo, null);
    assert.deepEqual(kitEdited.data.limits, { enabled: true, limit: 200 });
    assert.ok(kitEdited.blubber.storageLen >= kitEdited.blubber.usedLen);

    const rawEdited = client.svm.getAccount(state.address);
    assert.equal(rawEdited.exists, true);
    assert.deepEqual(
      MyAccount.encode(kitEdited.data),
      rawEdited.data.subarray(0, kitEdited.blubber.usedLen),
    );

    // 3. Create a second account and verify fetchMaybe, fetchAll, fetchAllMaybe, where, and fixedPrefixes.
    await sendDemoIx(0, state2, true);

    const missingRes = await fetchMaybeBlubberAccount(client, missing, MyAccount, {
      programAddress: DEMO_PROGRAM_ID,
    });
    assert.equal(missingRes.exists, false);

    await assert.rejects(
      () => fetchBlubberAccount(client.rpc, missing.address, MyAccount, { programAddress: DEMO_PROGRAM_ID }),
    );

    await assert.rejects(
      () => fetchAllBlubberAccounts(
        client,
        [state, missing, state2],
        MyAccount,
        { programAddress: DEMO_PROGRAM_ID },
      ),
    );
    const allRes = await fetchAllBlubberAccounts(
      client,
      [state, state2],
      MyAccount,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(allRes.length, 2);
    assert.equal(allRes[0]!.data.counter, 1n);
    assert.equal(allRes[1]!.data.counter, 0n);

    const allMaybeRes = await fetchAllMaybeBlubberAccounts(
      client,
      [state, missing, state2],
      MyAccount,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(allMaybeRes.length, 3);
    assert.equal(allMaybeRes[0]!.exists, true);
    assert.equal(allMaybeRes[0]!.data.counter, 1n);
    assert.equal(allMaybeRes[1]!.exists, false);
    assert.equal(allMaybeRes[2]!.exists, true);
    assert.equal(allMaybeRes[2]!.data.counter, 0n);

    const progAll = await fetchProgramBlubberAccounts(client, DEMO_PROGRAM_ID, MyAccount);
    assert.equal(progAll.length, 2);

    // `where` fixed-field equality filter sugar (coalesced memcmp!)
    const progWhere = await fetchProgramBlubberAccounts(client, DEMO_PROGRAM_ID, MyAccount, {
      where: { authority: payer.address, counter: 1n },
    });
    assert.equal(progWhere.length, 1);
    assert.equal(progWhere[0]!.address, state.address);

    // `fetchProgramBlubberFixedPrefixes` uses dataSlice to download only fixedPrefixLen bytes!
    const prefixes = await fetchProgramBlubberFixedPrefixes(client, DEMO_PROGRAM_ID, MyAccount, {
      where: { authority: payer.address },
    });
    assert.equal(prefixes.length, 2);
    const editedPrefix = prefixes.find((p) => p.address === state.address)!;
    assert.equal(editedPrefix.data.counter, 1n);
    assert.deepEqual(editedPrefix.data.limits, { enabled: true, limit: 200 });
    assert.equal(editedPrefix.blubber.usedLen, kitEdited.blubber.usedLen);

    // 4. Multi-account b.registry Kit helpers (sync decode + fetchAll + fetchProgram with onUnknown)
    const regSync = decodeBlubberRegistryAccount(rawEdited, DemoRegistry, {
      programAddress: DEMO_PROGRAM_ID,
    });
    assert.equal(regSync.namespace, 'account:MyAccount');

    const regMaybeBatch = await fetchAllMaybeBlubberRegistryAccounts(
      client,
      [state, missing],
      DemoRegistry,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(regMaybeBatch[0]!.exists, true);
    assert.equal(regMaybeBatch[1]!.exists, false);

    const regStrictBatch = await fetchAllBlubberRegistryAccounts(
      client,
      [state, state2],
      DemoRegistry,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(regStrictBatch.length, 2);
    assert.equal(regStrictBatch[0]!.namespace, 'account:MyAccount');

    // Inject an unknown-discriminator account owned by DEMO_PROGRAM_ID to verify onUnknown: 'throw' vs 'skip'
    const unknownAcct = await generateKeyPairSigner();
    client.svm.setAccount({
      address: unknownAcct.address,
      data: new Uint8Array([0xfe, 0xca, 0xfe, 0xca, 0xfe, 0xca, 0xfe, 0xca, 12, 0, 0, 0]),
      executable: false,
      lamports: lamports(1_000_000n),
      programAddress: DEMO_PROGRAM_ID,
      space: 12n,
    });
    await assert.rejects(
      () => fetchProgramBlubberRegistryAccounts(client, DEMO_PROGRAM_ID, DemoRegistry),
      (e) => isBlubberError(e, 'Discriminator'),
    );
    const regSkipped = await fetchProgramBlubberRegistryAccounts(client, DEMO_PROGRAM_ID, DemoRegistry, {
      onUnknown: 'skip',
    });
    assert.equal(regSkipped.length, 2);

    // 5. Security guards: wrong owner -> WrongOwner (0xB112), executable -> Unauthorized (0xB117).
    await assert.rejects(
      () => fetchBlubberAccount(client.rpc, state.address, MyAccount, { programAddress: OTHER_PROGRAM_ID }),
      (e) => isBlubberError(e, 'WrongOwner'),
    );

    const progAcct = client.svm.getAccount(DEMO_PROGRAM_ID);
    assert.equal(progAcct.exists, true);
    assert.equal(progAcct.executable, true);
    await assert.rejects(
      () => fetchBlubberAccount(client.rpc, DEMO_PROGRAM_ID, MyAccount, {
        programAddress: progAcct.programAddress,
      }),
      (e) => isBlubberError(e, 'Unauthorized'),
    );
  });

  const codegenSkipReason = REQUIRE_LITESVM
    ? false
    : !QUICKSTART_SO || !GENERATED_SCHEMA_TS || !existsSync(QUICKSTART_SO) || !existsSync(GENERATED_SCHEMA_TS)
      ? 'BLUBBER_QUICKSTART_SO / BLUBBER_GENERATED_SCHEMA_TS not set'
      : false;

  it(
    'executes Rust -> export_schema_json -> blubber-codegen --kit -> generated fetchQueue & fetchMyAccount against live LiteSVM SBF programs',
    { skip: codegenSkipReason },
    async () => {
      assert.ok(QUICKSTART_SO && existsSync(QUICKSTART_SO), `BLUBBER_QUICKSTART_SO missing: ${QUICKSTART_SO}`);
      assert.ok(DEMO_SO && existsSync(DEMO_SO), `BLUBBER_DEMO_SO missing: ${DEMO_SO}`);
      assert.ok(
        GENERATED_SCHEMA_TS && existsSync(GENERATED_SCHEMA_TS),
        `BLUBBER_GENERATED_SCHEMA_TS missing: ${GENERATED_SCHEMA_TS}`,
      );

      // Dynamically import the freshly generated TypeScript client emitted by blubber-codegen --kit.
      const gen = await import(pathToFileURL(GENERATED_SCHEMA_TS).href);

      const client = createClient().use(litesvmConnection());
      client.svm.addProgramFromFile(QUICKSTART_PROGRAM_ID, QUICKSTART_SO);
      client.svm.addProgramFromFile(DEMO_PROGRAM_ID, DEMO_SO);

      const payer = await generateKeyPairSigner();
      const authority = await generateKeyPairSigner();
      const queue = await generateKeyPairSigner();
      const demo = await generateKeyPairSigner();
      client.svm.airdrop(payer.address, lamports(10_000_000_000n));

      const sendTx = async (ix: Instruction): Promise<void> => {
        const tx = await pipe(
          createTransactionMessage({ version: 0 }),
          (m) => setTransactionMessageFeePayerSigner(payer, m),
          (m) => client.svm.setTransactionMessageLifetimeUsingLatestBlockhash(m),
          (m) => appendTransactionMessageInstruction(ix, m),
          (m) => signTransactionMessageWithSigners(m),
        );
        const res = client.svm.sendTransaction(tx);
        if ('err' in res && typeof res.err === 'function') {
          throw new Error(`LiteSVM tx failed: ${res.toString()}`);
        }
      };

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

      // 1. Create Queue (opcode 0) and push 42n, 1337n (opcode 1) on compiled blubber_quickstart.so.
      await sendTx({
        programAddress: QUICKSTART_PROGRAM_ID,
        accounts: queueAccounts(true),
        data: new Uint8Array([0]),
      });
      for (const val of [42n, 1337n]) {
        const data = new Uint8Array(9);
        data[0] = 1;
        new DataView(data.buffer).setBigUint64(1, val, true);
        await sendTx({
          programAddress: QUICKSTART_PROGRAM_ID,
          accounts: queueAccounts(false),
          data,
        });
      }

      // Fetch & decode live on-chain Queue bytes using generated fetchQueue helper!
      const fetchedQueue = await gen.fetchQueue(client, queue, { programAddress: QUICKSTART_PROGRAM_ID });
      assert.equal(fetchedQueue.data.authority, authority.address);
      assert.deepEqual(fetchedQueue.data.values, [42n, 1337n]);
      const rawQueue = client.svm.getAccount(queue.address);
      assert.equal(rawQueue.exists, true);
      assert.deepEqual(
        gen.Queue.encode(fetchedQueue.data),
        rawQueue.data.subarray(0, fetchedQueue.blubber.usedLen),
      );

      // 2. Create MyAccount (opcode 0) on compiled blubber_demo.so and decode via generated fetchMyAccount + AccountsRegistry!
      const demoAccounts = [
        { address: demo.address, role: AccountRole.WRITABLE_SIGNER, signer: demo },
        { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        { address: SYSTEM_PROGRAM, role: AccountRole.READONLY },
      ];
      await sendTx({
        programAddress: DEMO_PROGRAM_ID,
        accounts: demoAccounts,
        data: new Uint8Array([0]),
      });
      const fetchedDemo = await gen.fetchMyAccount(client, demo, { programAddress: DEMO_PROGRAM_ID });
      assert.equal(fetchedDemo.data.authority, payer.address);
      assert.equal(fetchedDemo.data.note, 'ready');
      assert.deepEqual(fetchedDemo.data.limits, { enabled: true, limit: 100 });

      const regQueue = gen.AccountsRegistry.decode(rawQueue.data);
      assert.equal(regQueue.namespace, 'account:Queue');
      const rawDemo = client.svm.getAccount(demo.address);
      assert.equal(rawDemo.exists, true);
      const regDemo = gen.AccountsRegistry.decode(rawDemo.data);
      assert.equal(regDemo.namespace, 'account:MyAccount');
    },
  );
});
