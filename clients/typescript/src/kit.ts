import {
  assertAccountExists, assertAccountsExist, fetchEncodedAccount, fetchEncodedAccounts, getBase64Encoder,
  type Account, type Address as KitAddress, type Commitment, type DataSlice, type EncodedAccount,
  type FetchAccountConfig, type FetchAccountsConfig, type GetAccountInfoApi, type GetMultipleAccountsApi,
  type GetProgramAccountsApi, type GetProgramAccountsMemcmpFilter, type MaybeEncodedAccount, type Rpc, type Slot,
} from '@solana/kit';
import {
  BlubberError,
  type AccountRegistry, type AccountSchema, type AccountView, type AnyAccountSchema, type DecodeOptions,
  type FieldMap, type FixedFieldsIn, type FixedFieldsOut, type RegistryDecoded, type RegistryViewed, type StructOut,
} from './index.js';

/** 16-byte Blubber account header metadata attached to every decoded Kit account. */
export interface BlubberAccountMeta { readonly usedLen: number; readonly storageLen: number; readonly spareLen: number; readonly editGen: number; }
export interface ClientWithRpc<TRpcMethods> { readonly rpc: Rpc<TRpcMethods>; }
export type RpcOrClient<TRpcMethods> = Rpc<TRpcMethods> | ClientWithRpc<TRpcMethods>;
export interface HasAddress<TAddress extends string = string> { readonly address: KitAddress<TAddress>; }
export type AddressLike<TAddress extends string = string> = KitAddress<TAddress> | HasAddress<TAddress>;
export type BlubberAccount<TData extends object, TAddress extends string = string> = Account<TData, TAddress> & { readonly blubber: BlubberAccountMeta };
export type MaybeBlubberAccount<TData extends object, TAddress extends string = string> = { readonly address: KitAddress<TAddress>; readonly exists: false } | (BlubberAccount<TData, TAddress> & { readonly exists: true });
export type BlubberRegistryAccount<A extends readonly AnyAccountSchema[], TAddress extends string = string> = Account<RegistryDecoded<A[number]>['data'], TAddress> & { readonly namespace: RegistryDecoded<A[number]>['namespace']; readonly blubber: BlubberAccountMeta };
export type MaybeBlubberRegistryAccount<A extends readonly AnyAccountSchema[], TAddress extends string = string> = { readonly address: KitAddress<TAddress>; readonly exists: false } | (BlubberRegistryAccount<A, TAddress> & { readonly exists: true });
export type BlubberRegistryViewAccount<A extends readonly AnyAccountSchema[], TAddress extends string = string> = Account<RegistryViewed<A[number]>['view'], TAddress> & { readonly namespace: RegistryViewed<A[number]>['namespace']; readonly blubber: BlubberAccountMeta };
export type MaybeBlubberRegistryViewAccount<A extends readonly AnyAccountSchema[], TAddress extends string = string> = { readonly address: KitAddress<TAddress>; readonly exists: false } | (BlubberRegistryViewAccount<A, TAddress> & { readonly exists: true });

export interface KitFetchConfig extends FetchAccountConfig { readonly maxDepth?: number; }
export interface KitFetchAllConfig extends FetchAccountsConfig { readonly maxDepth?: number; }
export interface KitProgramConfig<F extends FieldMap = FieldMap> {
  readonly abortSignal?: AbortSignal; readonly commitment?: Commitment; readonly minContextSlot?: Slot;
  readonly where?: Partial<FixedFieldsIn<F>>; readonly filters?: readonly GetProgramAccountsMemcmpFilter[]; readonly maxDepth?: number;
}
export interface KitRegistryProgramConfig {
  readonly abortSignal?: AbortSignal; readonly commitment?: Commitment; readonly minContextSlot?: Slot;
  readonly filters?: readonly GetProgramAccountsMemcmpFilter[]; readonly onUnknown?: 'throw' | 'skip'; readonly maxDepth?: number;
}

const BASE64_ENC = /* @__PURE__ */ getBase64Encoder();
const unwrapRpc = <T>(r: RpcOrClient<T>): Rpc<T> => ('rpc' in r ? r.rpc : r);
const unwrapAddr = <T extends string>(a: AddressLike<T>): KitAddress<T> => (typeof a === 'string' ? a : a.address);
const dopts = (maxDepth?: number): DecodeOptions | undefined => (maxDepth === undefined ? undefined : { maxDepth });

function assertFailClosed(encoded: EncodedAccount, expectedProgram: KitAddress): Uint8Array {
  if (encoded.programAddress !== expectedProgram) throw new BlubberError('WrongOwner', null, `expected ${expectedProgram}, got ${encoded.programAddress}`);
  if (encoded.executable) throw new BlubberError('Unauthorized', null, 'executable account');
  if (encoded.lamports <= 0n) throw new BlubberError('Closed', null, 'zero-lamport account');
  return Uint8Array.from(encoded.data);
}

const toFetchCfg = (c?: FetchAccountConfig): FetchAccountConfig => ({
  ...(c?.abortSignal !== undefined ? { abortSignal: c.abortSignal } : {}),
  ...(c?.commitment !== undefined ? { commitment: c.commitment } : {}),
  ...(c?.minContextSlot !== undefined ? { minContextSlot: c.minContextSlot } : {}),
});

const wrap = <TData extends object, TAddress extends string>(e: EncodedAccount<TAddress>, data: TData, blubber: BlubberAccountMeta): BlubberAccount<TData, TAddress> =>
  ({ address: e.address, executable: e.executable, lamports: e.lamports, programAddress: e.programAddress, space: e.space, data, blubber });

const toEncoded = (address: KitAddress, i: { readonly data: readonly [string, ...unknown[]]; readonly executable: boolean; readonly lamports: EncodedAccount['lamports']; readonly owner: KitAddress; readonly space: EncodedAccount['space'] }): EncodedAccount =>
  ({ address, data: BASE64_ENC.encode(i.data[0]), executable: i.executable, lamports: i.lamports, programAddress: i.owner, space: i.space });

async function fetchChunked(rpcOrClient: RpcOrClient<GetMultipleAccountsApi>, addresses: readonly AddressLike[], c?: KitFetchAllConfig): Promise<MaybeEncodedAccount[]> {
  c?.abortSignal?.throwIfAborted();
  const rpc = unwrapRpc(rpcOrClient), addrs = addresses.map(unwrapAddr), cfg = toFetchCfg(c), out: MaybeEncodedAccount[] = [];
  for (let i = 0; i < addrs.length; i += 100) out.push(...(await fetchEncodedAccounts(rpc, addrs.slice(i, i + 100), cfg)));
  return out;
}

async function fetchProgramRows(
  rpcOrClient: RpcOrClient<GetProgramAccountsApi>, programAddress: KitAddress,
  filters?: readonly GetProgramAccountsMemcmpFilter[], dataSlice?: DataSlice,
  c?: { readonly abortSignal?: AbortSignal; readonly commitment?: Commitment; readonly minContextSlot?: Slot },
): Promise<EncodedAccount[]> {
  const cfg = {
    encoding: 'base64' as const,
    ...(filters?.length ? { filters } : {}),
    ...(dataSlice !== undefined ? { dataSlice } : {}),
    ...(c?.commitment !== undefined ? { commitment: c.commitment } : {}),
    ...(c?.minContextSlot !== undefined ? { minContextSlot: c.minContextSlot } : {}),
  };
  const rows = await unwrapRpc(rpcOrClient).getProgramAccounts(programAddress, cfg).send(c?.abortSignal ? { abortSignal: c.abortSignal } : undefined);
  return rows.map((r) => toEncoded(r.pubkey, r.account));
}

function maybeMap<TAddress extends string, TOut extends object>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>, expected: KitAddress, fn: (a: EncodedAccount<TAddress>, snap: Uint8Array) => TOut,
): any {
  if ('exists' in encoded) return encoded.exists ? { ...fn(encoded, assertFailClosed(encoded, expected)), exists: true } : { address: encoded.address, exists: false };
  return fn(encoded, assertFailClosed(encoded, expected));
}

/**
 * Bind a Blubber `AccountSchema` to its owning `programAddress` with fail-closed `@solana/kit` guards
 * (`programAddress`, `!executable`, `lamports > 0n`, `ver === 2`, `!FLAG_CLOSED`, `!FLAG_CPI_LOCK`, `disc !== [0xFF; 8]`, owned buffer snapshot).
 */
export function kitAccount<Namespace extends string, F extends FieldMap>(schema: AccountSchema<Namespace, F>, programAddress: AddressLike) {
  const expected = unwrapAddr(programAddress);

  function decode<A extends string = string>(e: EncodedAccount<A>, o?: DecodeOptions): BlubberAccount<StructOut<F>, A>;
  function decode<A extends string = string>(e: MaybeEncodedAccount<A>, o?: DecodeOptions): MaybeBlubberAccount<StructOut<F>, A>;
  function decode<A extends string = string>(e: EncodedAccount<A> | MaybeEncodedAccount<A>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const r = schema.decodeEnvelope(snap, o); return wrap(a, r.data, { usedLen: r.usedLen, storageLen: r.storageLen, spareLen: r.spareLen, editGen: r.editGen }); });
  }

  function view<A extends string = string>(e: EncodedAccount<A>, o?: DecodeOptions): BlubberAccount<AccountView<F>, A>;
  function view<A extends string = string>(e: MaybeEncodedAccount<A>, o?: DecodeOptions): MaybeBlubberAccount<AccountView<F>, A>;
  function view<A extends string = string>(e: EncodedAccount<A> | MaybeEncodedAccount<A>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const v = schema.view(snap, o); return wrap(a, v, { usedLen: v.usedLen, storageLen: v.storageLen, spareLen: v.spareLen, editGen: v.editGen }); });
  }

  function viewUnchecked<A extends string = string>(e: EncodedAccount<A>, o?: DecodeOptions): BlubberAccount<AccountView<F>, A>;
  function viewUnchecked<A extends string = string>(e: MaybeEncodedAccount<A>, o?: DecodeOptions): MaybeBlubberAccount<AccountView<F>, A>;
  function viewUnchecked<A extends string = string>(e: EncodedAccount<A> | MaybeEncodedAccount<A>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const v = schema.viewUnchecked(snap, o); return wrap(a, v, { usedLen: v.usedLen, storageLen: v.storageLen, spareLen: v.spareLen, editGen: v.editGen }); });
  }

  function decodeFixedPrefix<A extends string = string>(e: EncodedAccount<A>, o?: DecodeOptions): BlubberAccount<FixedFieldsOut<F>, A>;
  function decodeFixedPrefix<A extends string = string>(e: MaybeEncodedAccount<A>, o?: DecodeOptions): MaybeBlubberAccount<FixedFieldsOut<F>, A>;
  function decodeFixedPrefix<A extends string = string>(e: EncodedAccount<A> | MaybeEncodedAccount<A>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => {
      const r = schema.decodeFixedPrefix(snap, { ...(a.space !== undefined ? { storageLen: Number(a.space) } : {}), ...(o?.maxDepth !== undefined ? { maxDepth: o.maxDepth } : {}) });
      return wrap(a, r.data, { usedLen: r.usedLen, storageLen: r.storageLen ?? snap.length, spareLen: r.spareLen ?? 0, editGen: r.editGen });
    });
  }

  const progFilters = (c?: KitProgramConfig<F>): GetProgramAccountsMemcmpFilter[] =>
    [...schema.memcmpFilters(c?.where ? { where: c.where } : undefined), ...(c?.filters ?? [])];

  return {
    schema, programAddress: expected, decode, view, viewUnchecked, decodeFixedPrefix,
    async fetchMaybe<A extends string = string>(rpc: RpcOrClient<GetAccountInfoApi>, addr: AddressLike<A>, c?: KitFetchConfig): Promise<MaybeBlubberAccount<StructOut<F>, A>> {
      return decode(await fetchEncodedAccount(unwrapRpc(rpc), unwrapAddr(addr), toFetchCfg(c)), dopts(c?.maxDepth));
    },
    async fetch<A extends string = string>(rpc: RpcOrClient<GetAccountInfoApi>, addr: AddressLike<A>, c?: KitFetchConfig): Promise<BlubberAccount<StructOut<F>, A>> {
      const m = await fetchEncodedAccount(unwrapRpc(rpc), unwrapAddr(addr), toFetchCfg(c));
      assertAccountExists(m);
      return decode(m, dopts(c?.maxDepth));
    },
    async fetchAllMaybe(rpc: RpcOrClient<GetMultipleAccountsApi>, addrs: readonly AddressLike[], c?: KitFetchAllConfig): Promise<MaybeBlubberAccount<StructOut<F>>[]> {
      return (await fetchChunked(rpc, addrs, c)).map((m) => decode(m, dopts(c?.maxDepth)));
    },
    async fetchAll(rpc: RpcOrClient<GetMultipleAccountsApi>, addrs: readonly AddressLike[], c?: KitFetchAllConfig): Promise<BlubberAccount<StructOut<F>>[]> {
      const rows = await fetchChunked(rpc, addrs, c);
      assertAccountsExist(rows);
      return rows.map((e) => decode(e, dopts(c?.maxDepth)));
    },
    async fetchFixedPrefix(rpc: RpcOrClient<GetMultipleAccountsApi>, addresses: readonly AddressLike[], c?: KitFetchAllConfig): Promise<MaybeBlubberAccount<FixedFieldsOut<F>>[]> {
      c?.abortSignal?.throwIfAborted();
      const r = unwrapRpc(rpc), addrs = addresses.map(unwrapAddr), out: MaybeBlubberAccount<FixedFieldsOut<F>>[] = [];
      const cfg = { encoding: 'base64' as const, dataSlice: schema.fixedPrefixDataSlice, ...(c?.commitment !== undefined ? { commitment: c.commitment } : {}), ...(c?.minContextSlot !== undefined ? { minContextSlot: c.minContextSlot } : {}) };
      const sendOpts = c?.abortSignal ? { abortSignal: c.abortSignal } : undefined;
      for (let i = 0; i < addrs.length; i += 100) {
        const batch = addrs.slice(i, i + 100), { value } = await r.getMultipleAccounts(batch, cfg).send(sendOpts);
        for (let j = 0; j < batch.length; j++) {
          const info = value[j], addr = batch[j]!;
          out.push(info ? { ...decodeFixedPrefix(toEncoded(addr, info), dopts(c?.maxDepth)), exists: true } : { address: addr, exists: false });
        }
      }
      return out;
    },
    async fetchProgram(rpc: RpcOrClient<GetProgramAccountsApi>, c?: KitProgramConfig<F>): Promise<BlubberAccount<StructOut<F>>[]> {
      return (await fetchProgramRows(rpc, expected, progFilters(c), undefined, c)).map((e) => decode(e, dopts(c?.maxDepth)));
    },
    async fetchProgramFixedPrefixes(rpc: RpcOrClient<GetProgramAccountsApi>, c?: KitProgramConfig<F>): Promise<BlubberAccount<FixedFieldsOut<F>>[]> {
      return (await fetchProgramRows(rpc, expected, progFilters(c), schema.fixedPrefixDataSlice, c)).map((e) => decodeFixedPrefix(e, dopts(c?.maxDepth)));
    },
  };
}

/**
 * Bind a multi-account `AccountRegistry` to its owning `programAddress` with fail-closed `@solana/kit` guards.
 */
export function kitRegistry<const A extends readonly AnyAccountSchema[]>(reg: AccountRegistry<A>, programAddress: AddressLike) {
  const expected = unwrapAddr(programAddress);

  function decode<Addr extends string = string>(e: EncodedAccount<Addr>, o?: DecodeOptions): BlubberRegistryAccount<A, Addr>;
  function decode<Addr extends string = string>(e: MaybeEncodedAccount<Addr>, o?: DecodeOptions): MaybeBlubberRegistryAccount<A, Addr>;
  function decode<Addr extends string = string>(e: EncodedAccount<Addr> | MaybeEncodedAccount<Addr>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const d = reg.decode(snap, o); return { ...wrap(a, d.data, { usedLen: d.usedLen, storageLen: d.storageLen, spareLen: d.spareLen, editGen: d.editGen }), namespace: d.namespace }; });
  }

  function view<Addr extends string = string>(e: EncodedAccount<Addr>, o?: DecodeOptions): BlubberRegistryViewAccount<A, Addr>;
  function view<Addr extends string = string>(e: MaybeEncodedAccount<Addr>, o?: DecodeOptions): MaybeBlubberRegistryViewAccount<A, Addr>;
  function view<Addr extends string = string>(e: EncodedAccount<Addr> | MaybeEncodedAccount<Addr>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const r = reg.view(snap, o), v = r.view; return { ...wrap(a, v, { usedLen: v.usedLen, storageLen: v.storageLen, spareLen: v.spareLen, editGen: v.editGen }), namespace: r.namespace }; });
  }

  function viewUnchecked<Addr extends string = string>(e: EncodedAccount<Addr>, o?: DecodeOptions): BlubberRegistryViewAccount<A, Addr>;
  function viewUnchecked<Addr extends string = string>(e: MaybeEncodedAccount<Addr>, o?: DecodeOptions): MaybeBlubberRegistryViewAccount<A, Addr>;
  function viewUnchecked<Addr extends string = string>(e: EncodedAccount<Addr> | MaybeEncodedAccount<Addr>, o?: DecodeOptions) {
    return maybeMap(e, expected, (a, snap) => { const r = reg.viewUnchecked(snap, o), v = r.view; return { ...wrap(a, v, { usedLen: v.usedLen, storageLen: v.storageLen, spareLen: v.spareLen, editGen: v.editGen }), namespace: r.namespace }; });
  }

  return {
    registry: reg, programAddress: expected, decode, view, viewUnchecked,
    async fetchMaybe<Addr extends string = string>(rpc: RpcOrClient<GetAccountInfoApi>, addr: AddressLike<Addr>, c?: KitFetchConfig): Promise<MaybeBlubberRegistryAccount<A, Addr>> {
      return decode(await fetchEncodedAccount(unwrapRpc(rpc), unwrapAddr(addr), toFetchCfg(c)), dopts(c?.maxDepth));
    },
    async fetch<Addr extends string = string>(rpc: RpcOrClient<GetAccountInfoApi>, addr: AddressLike<Addr>, c?: KitFetchConfig): Promise<BlubberRegistryAccount<A, Addr>> {
      const m = await fetchEncodedAccount(unwrapRpc(rpc), unwrapAddr(addr), toFetchCfg(c));
      assertAccountExists(m);
      return decode(m, dopts(c?.maxDepth));
    },
    async fetchAllMaybe(rpc: RpcOrClient<GetMultipleAccountsApi>, addrs: readonly AddressLike[], c?: KitFetchAllConfig): Promise<MaybeBlubberRegistryAccount<A>[]> {
      return (await fetchChunked(rpc, addrs, c)).map((m) => decode(m, dopts(c?.maxDepth)));
    },
    async fetchAll(rpc: RpcOrClient<GetMultipleAccountsApi>, addrs: readonly AddressLike[], c?: KitFetchAllConfig): Promise<BlubberRegistryAccount<A>[]> {
      const rows = await fetchChunked(rpc, addrs, c);
      assertAccountsExist(rows);
      return rows.map((e) => decode(e, dopts(c?.maxDepth)));
    },
    async fetchProgram(rpc: RpcOrClient<GetProgramAccountsApi>, c?: KitRegistryProgramConfig): Promise<BlubberRegistryAccount<A>[]> {
      const rows = await fetchProgramRows(rpc, expected, c?.filters, undefined, c), skip = (c?.onUnknown ?? 'throw') === 'skip', out: BlubberRegistryAccount<A>[] = [];
      for (const e of rows) if (!skip || reg.identify(e.data) !== null) out.push(decode(e, dopts(c?.maxDepth)));
      return out;
    },
  };
}
