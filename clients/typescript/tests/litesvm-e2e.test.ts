import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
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
import { b, isBlubberError } from '@blubber/client';
import {
  fetchAllBlubberAccounts,
  fetchBlubberAccount,
  fetchMaybeBlubberAccount,
  fetchProgramBlubberAccounts,
} from '@blubber/client/kit';

const DEMO_SO = process.env.BLUBBER_DEMO_SO;
const SYSTEM_PROGRAM = address('11111111111111111111111111111111');
const DEMO_PROGRAM_ID = address('B1ubberDemo11111111111111111111111111111111');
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

describe('Tier 3: Live LiteSVM E2E against compiled blubber_demo.so', () => {
  const skipReason = !DEMO_SO
    ? 'BLUBBER_DEMO_SO not set; set BLUBBER_DEMO_SO=/path/to/blubber_demo.so to run live LiteSVM E2E'
    : !existsSync(DEMO_SO)
      ? `BLUBBER_DEMO_SO file not found at ${DEMO_SO}`
      : false;

  it('executes init (opcode 0) and edit tour (opcode 2), decodes via core + kit, and enforces owner/executable guards', { skip: skipReason }, async () => {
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

    // Kit decode via RPC bridge.
    const kitInit = await fetchBlubberAccount(client.rpc, state.address, MyAccount, {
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

    // Round-trip encoded bytes match on-chain active prefix byte-for-byte.
    const rawEdited = client.svm.getAccount(state.address);
    assert.equal(rawEdited.exists, true);
    assert.deepEqual(
      MyAccount.encode(kitEdited.data),
      rawEdited.data.subarray(0, kitEdited.blubber.usedLen),
    );

    // 3. Create a second account and verify fetchMaybe, fetchAll, and fetchProgramBlubberAccounts.
    await sendDemoIx(0, state2, true);

    const missingRes = await fetchMaybeBlubberAccount(client.rpc, missing.address, MyAccount, {
      programAddress: DEMO_PROGRAM_ID,
    });
    assert.equal(missingRes.exists, false);

    await assert.rejects(
      () => fetchBlubberAccount(client.rpc, missing.address, MyAccount, { programAddress: DEMO_PROGRAM_ID }),
    );

    const allRes = await fetchAllBlubberAccounts(
      client.rpc,
      [state.address, missing.address, state2.address],
      MyAccount,
      { programAddress: DEMO_PROGRAM_ID },
    );
    assert.equal(allRes.length, 3);
    assert.equal(allRes[0]!.exists, true);
    assert.equal(allRes[0]!.data.counter, 1n);
    assert.equal(allRes[1]!.exists, false);
    assert.equal(allRes[2]!.exists, true);
    assert.equal(allRes[2]!.data.counter, 0n);

    const progAll = await fetchProgramBlubberAccounts(client.rpc, DEMO_PROGRAM_ID, MyAccount);
    assert.equal(progAll.length, 2);

    const progFiltered = await fetchProgramBlubberAccounts(client.rpc, DEMO_PROGRAM_ID, MyAccount, {
      filters: [MyAccount.memcmp('counter', 1n)],
    });
    assert.equal(progFiltered.length, 1);
    assert.equal(progFiltered[0]!.address, state.address);

    // 4. Security guards: wrong owner -> WrongOwner (0xB112), executable -> Unauthorized (0xB117).
    await assert.rejects(
      () => fetchBlubberAccount(client.rpc, state.address, MyAccount, { programAddress: OTHER_PROGRAM_ID }),
      (e) => isBlubberError(e, 'WrongOwner'),
    );

    // Executable account guard: DEMO_PROGRAM_ID itself is executable (owned by BPF Loader).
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
});
