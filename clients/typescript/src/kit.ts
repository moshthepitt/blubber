import {
  assertAccountExists,
  assertAccountsExist,
  fetchEncodedAccount,
  fetchEncodedAccounts,
  getBase64Encoder,
  type Account,
  type Address as KitAddress,
  type Commitment,
  type DataSlice,
  type EncodedAccount,
  type FetchAccountConfig,
  type FetchAccountsConfig,
  type GetAccountInfoApi,
  type GetMultipleAccountsApi,
  type GetProgramAccountsApi,
  type GetProgramAccountsMemcmpFilter,
  type MaybeEncodedAccount,
  type Rpc,
  type Slot,
} from '@solana/kit';
import {
  BlubberError,
  type AccountRegistry,
  type AccountSchema,
  type AnyAccountSchema,
  type DecodeOptions,
  type FieldMap,
  type FixedFieldsIn,
  type FixedFieldsOut,
  type RegistryDecoded,
  type StructOut,
} from './index.js';
import { viewAccount, type AccountView } from './view.js';

/** Blubber 12-byte Format 1 header lengths attached to every decoded Kit account. */
export interface BlubberAccountMeta {
  readonly usedLen: number;
  readonly storageLen: number;
  readonly spareLen: number;
}

/** Structural match for `@solana/kit` / Gill clients exposing an `.rpc` handle. */
export interface ClientWithRpc<TRpcMethods> {
  readonly rpc: Rpc<TRpcMethods>;
}

/** Accepts either a bare `@solana/kit` `Rpc<T>` or a Kit v8 / Gill client with `.rpc`. */
export type RpcOrClient<TRpcMethods> = Rpc<TRpcMethods> | ClientWithRpc<TRpcMethods>;

/** Structural match for objects carrying a `@solana/kit` `address` (for example `KeyPairSigner` or `Account`). */
export interface HasAddress<TAddress extends string = string> {
  readonly address: KitAddress<TAddress>;
}

/** Accepts either a `@solana/kit` `Address` string or any object exposing `.address`. */
export type AddressLike<TAddress extends string = string> = KitAddress<TAddress> | HasAddress<TAddress>;

/** Authenticated, decoded Blubber account compatible with `@solana/kit` `Account<TData, TAddress>`. */
export type BlubberAccount<
  TData extends object,
  TAddress extends string = string,
> = Account<TData, TAddress> & {
  readonly blubber: BlubberAccountMeta;
};

/** Optional variant of `BlubberAccount` returned by `fetchMaybe*` / `decodeBlubberAccount(maybe)`. */
export type MaybeBlubberAccount<
  TData extends object,
  TAddress extends string = string,
> =
  | { readonly address: KitAddress<TAddress>; readonly exists: false }
  | (BlubberAccount<TData, TAddress> & { readonly exists: true });

/** Authenticated account decoded through a multi-account `b.registry(...)`. */
export type BlubberRegistryAccount<
  A extends readonly AnyAccountSchema[],
  TAddress extends string = string,
> = Account<RegistryDecoded<A[number]>['data'], TAddress> & {
  readonly namespace: RegistryDecoded<A[number]>['namespace'];
  readonly blubber: BlubberAccountMeta;
};

/** Optional variant of `BlubberRegistryAccount`. */
export type MaybeBlubberRegistryAccount<
  A extends readonly AnyAccountSchema[],
  TAddress extends string = string,
> =
  | { readonly address: KitAddress<TAddress>; readonly exists: false }
  | (BlubberRegistryAccount<A, TAddress> & { readonly exists: true });

/** Authentication and decoding config for sync `decodeBlubber*` helpers. */
export interface DecodeBlubberAccountConfig {
  /** Expected owning program address (enforces `WrongOwner` check). */
  readonly programAddress: AddressLike;
  readonly maxDepth?: number;
}

export interface FetchBlubberAccountConfig extends FetchAccountConfig {
  /** Expected owning program address (enforces `WrongOwner` check). */
  readonly programAddress: AddressLike;
  readonly maxDepth?: number;
}

export interface FetchAllBlubberAccountsConfig extends FetchAccountsConfig {
  /** Expected owning program address (enforces `WrongOwner` check). */
  readonly programAddress: AddressLike;
  readonly maxDepth?: number;
}

export interface FetchProgramBlubberAccountsConfig<F extends FieldMap = FieldMap> {
  readonly abortSignal?: AbortSignal;
  readonly commitment?: Commitment;
  readonly minContextSlot?: Slot;
  /** Fixed-width field equality filters, automatically coalesced into minimal `memcmp` filters. */
  readonly where?: Partial<FixedFieldsIn<F>>;
  /** Additional `memcmp` filters appended after the account discriminator and `where` filters. */
  readonly filters?: readonly GetProgramAccountsMemcmpFilter[];
  readonly maxDepth?: number;
}

export interface FetchProgramBlubberRegistryAccountsConfig {
  readonly abortSignal?: AbortSignal;
  readonly commitment?: Commitment;
  readonly minContextSlot?: Slot;
  /** Additional `memcmp` filters passed to `getProgramAccounts`. */
  readonly filters?: readonly GetProgramAccountsMemcmpFilter[];
  /**
   * Policy when an account owned by `programAddress` has an unrecognised discriminator:
   * `'throw'` (default, fail-closed) or `'skip'`.
   */
  readonly onUnknown?: 'throw' | 'skip';
  readonly maxDepth?: number;
}

const BASE64_ENCODER = /* @__PURE__ */ getBase64Encoder();

const unwrapRpc = <T>(rpcOrClient: RpcOrClient<T>): Rpc<T> =>
  'rpc' in rpcOrClient ? rpcOrClient.rpc : rpcOrClient;

const unwrapAddress = <TAddress extends string>(addressOrObj: AddressLike<TAddress>): KitAddress<TAddress> =>
  typeof addressOrObj === 'string' ? addressOrObj : addressOrObj.address;

function decodeOptsOf(maxDepth: number | undefined): DecodeOptions | undefined {
  return maxDepth === undefined ? undefined : { maxDepth };
}

function assertOwnerAndNonExecutable(encoded: EncodedAccount, expectedProgram: KitAddress): void {
  if (encoded.programAddress !== expectedProgram) {
    throw new BlubberError(
      'WrongOwner',
      null,
      `expected owner ${expectedProgram}, got ${encoded.programAddress}`,
    );
  }
  if (encoded.executable) {
    throw new BlubberError('Unauthorized', null, 'executable accounts cannot be decoded as Blubber state');
  }
}

function toFetchConfig(config: FetchAccountConfig): FetchAccountConfig {
  const out: FetchAccountConfig = {};
  if (config.abortSignal !== undefined) out.abortSignal = config.abortSignal;
  if (config.commitment !== undefined) out.commitment = config.commitment;
  if (config.minContextSlot !== undefined) out.minContextSlot = config.minContextSlot;
  return out;
}

function buildAccount<TData extends object, TAddress extends string>(
  encoded: EncodedAccount<TAddress>,
  data: TData,
  usedLen: number,
  storageLen: number,
  spareLen: number,
): BlubberAccount<TData, TAddress> {
  return {
    address: encoded.address,
    executable: encoded.executable,
    lamports: encoded.lamports,
    programAddress: encoded.programAddress,
    space: encoded.space,
    data,
    blubber: { usedLen, storageLen, spareLen },
  };
}

function decodeMaybe<TAddress extends string, TOut extends object>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>,
  config: DecodeBlubberAccountConfig,
  decodeOne: (acct: EncodedAccount<TAddress>) => TOut,
): TOut | { readonly address: KitAddress<TAddress>; readonly exists: false } | (TOut & { readonly exists: true }) {
  if ('exists' in encoded) {
    if (!encoded.exists) return { address: encoded.address, exists: false };
    assertOwnerAndNonExecutable(encoded, unwrapAddress(config.programAddress));
    return { ...decodeOne(encoded), exists: true };
  }
  assertOwnerAndNonExecutable(encoded, unwrapAddress(config.programAddress));
  return decodeOne(encoded);
}

/**
 * Synchronously authenticate (`programAddress`, `!executable`) and decode an `EncodedAccount` or `MaybeEncodedAccount`.
 * Preserves `BlubberError` (`0xB101`..`0xB122`, `offset`, `path`) and `.blubber` metadata; composes directly with
 * Kit subscriptions, reactive stores, LiteSVM, and Yellowstone gRPC.
 */
export function decodeBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<StructOut<F>, TAddress>;
export function decodeBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): MaybeBlubberAccount<StructOut<F>, TAddress>;
export function decodeBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<StructOut<F>, TAddress> | MaybeBlubberAccount<StructOut<F>, TAddress> {
  return decodeMaybe(encoded, config, (acct) => {
    const env = schema.decodeEnvelope(acct.data, decodeOptsOf(config.maxDepth));
    return buildAccount(acct, env.data, env.usedLen, env.storageLen, env.spareLen);
  });
}

/**
 * Synchronously authenticate (`programAddress`, `!executable`) and open a zero-copy `AccountView` over an
 * `EncodedAccount` or `MaybeEncodedAccount`, avoiding decoding unaccessed fields or map entries.
 */
export function viewBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<AccountView<F>, TAddress>;
export function viewBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): MaybeBlubberAccount<AccountView<F>, TAddress>;
export function viewBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<AccountView<F>, TAddress> | MaybeBlubberAccount<AccountView<F>, TAddress> {
  return decodeMaybe(encoded, config, (acct) => {
    const view = viewAccount(schema, acct.data, decodeOptsOf(config.maxDepth));
    return buildAccount(acct, view, view.usedLen, view.storageLen, view.spareLen);
  });
}

/**
 * Synchronously authenticate and decode only the fixed-width prefix of an `EncodedAccount` or `MaybeEncodedAccount`
 * (for example returned from a `dataSlice: schema.fixedPrefixDataSlice` RPC query).
 * Uses `Number(encoded.space)` as `storageLen` to enforce `usedLen <= space` and populate `.blubber.spareLen`.
 */
export function decodeBlubberFixedPrefix<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<FixedFieldsOut<F>, TAddress>;
export function decodeBlubberFixedPrefix<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): MaybeBlubberAccount<FixedFieldsOut<F>, TAddress>;
export function decodeBlubberFixedPrefix<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: DecodeBlubberAccountConfig,
): BlubberAccount<FixedFieldsOut<F>, TAddress> | MaybeBlubberAccount<FixedFieldsOut<F>, TAddress> {
  return decodeMaybe(encoded, config, (acct) => {
    const env = schema.decodeFixedPrefix(acct.data, {
      ...(acct.space !== undefined ? { storageLen: Number(acct.space) } : {}),
      ...(config.maxDepth !== undefined ? { maxDepth: config.maxDepth } : {}),
    });
    return buildAccount(acct, env.data, env.usedLen, env.storageLen ?? acct.data.length, env.spareLen ?? 0);
  });
}

/**
 * Synchronously authenticate and dispatch-decode an `EncodedAccount` or `MaybeEncodedAccount` via a `b.registry(...)`.
 */
export function decodeBlubberRegistryAccount<
  const A extends readonly AnyAccountSchema[],
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress>,
  reg: AccountRegistry<A>,
  config: DecodeBlubberAccountConfig,
): BlubberRegistryAccount<A, TAddress>;
export function decodeBlubberRegistryAccount<
  const A extends readonly AnyAccountSchema[],
  TAddress extends string = string,
>(
  encoded: MaybeEncodedAccount<TAddress>,
  reg: AccountRegistry<A>,
  config: DecodeBlubberAccountConfig,
): MaybeBlubberRegistryAccount<A, TAddress>;
export function decodeBlubberRegistryAccount<
  const A extends readonly AnyAccountSchema[],
  TAddress extends string = string,
>(
  encoded: EncodedAccount<TAddress> | MaybeEncodedAccount<TAddress>,
  reg: AccountRegistry<A>,
  config: DecodeBlubberAccountConfig,
): BlubberRegistryAccount<A, TAddress> | MaybeBlubberRegistryAccount<A, TAddress> {
  return decodeMaybe(encoded, config, (acct) => {
    const d = reg.decode(acct.data, decodeOptsOf(config.maxDepth));
    return { ...buildAccount(acct, d.data, d.usedLen, d.storageLen, d.spareLen), namespace: d.namespace };
  });
}

/**
 * Fetches an account via `@solana/kit`, enforcing owner and non-executable guards before Format 1 decoding.
 * Returns `{ address, exists: false }` when the account does not exist on-chain.
 */
export async function fetchMaybeBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  rpcOrClient: RpcOrClient<GetAccountInfoApi>,
  address: AddressLike<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<MaybeBlubberAccount<StructOut<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(unwrapRpc(rpcOrClient), unwrapAddress(address), toFetchConfig(config));
  return decodeBlubberAccount(maybe, schema, config);
}

/**
 * Fetches an existing account via `@solana/kit`, throwing if missing, wrong owner, executable, or invalid Format 1.
 */
export async function fetchBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  rpcOrClient: RpcOrClient<GetAccountInfoApi>,
  address: AddressLike<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<BlubberAccount<StructOut<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(unwrapRpc(rpcOrClient), unwrapAddress(address), toFetchConfig(config));
  assertAccountExists(maybe);
  return decodeBlubberAccount(maybe, schema, config);
}

/**
 * Fetches an account via `@solana/kit` and opens a lazy zero-copy `AccountView`, enforcing owner
 * and non-executable guards without decoding unaccessed fields or map entries.
 * Returns `{ address, exists: false }` when the account does not exist on-chain.
 */
export async function fetchMaybeBlubberAccountView<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  rpcOrClient: RpcOrClient<GetAccountInfoApi>,
  address: AddressLike<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<MaybeBlubberAccount<AccountView<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(unwrapRpc(rpcOrClient), unwrapAddress(address), toFetchConfig(config));
  return viewBlubberAccount(maybe, schema, config);
}

/**
 * Fetches an existing account via `@solana/kit` and opens a lazy zero-copy `AccountView`,
 * throwing if missing, wrong owner, executable, or invalid Format 1 header.
 */
export async function fetchBlubberAccountView<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  rpcOrClient: RpcOrClient<GetAccountInfoApi>,
  address: AddressLike<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<BlubberAccount<AccountView<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(unwrapRpc(rpcOrClient), unwrapAddress(address), toFetchConfig(config));
  assertAccountExists(maybe);
  return viewBlubberAccount(maybe, schema, config);
}

async function fetchEncodedAccountsChunked(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  config: FetchAllBlubberAccountsConfig,
): Promise<MaybeEncodedAccount[]> {
  config.abortSignal?.throwIfAborted();
  const rpc = unwrapRpc(rpcOrClient);
  const addrs = addresses.map(unwrapAddress);
  const fetchCfg = toFetchConfig(config);
  const out: MaybeEncodedAccount[] = [];
  for (let i = 0; i < addrs.length; i += 100) {
    out.push(...(await fetchEncodedAccounts(rpc, addrs.slice(i, i + 100), fetchCfg)));
  }
  return out;
}

/**
 * Fetches a batch of accounts via chunked `getMultipleAccounts` (100 addresses per RPC call),
 * returning `MaybeBlubberAccount[]` with `{ address, exists: false }` for missing entries.
 */
export async function fetchAllMaybeBlubberAccounts<
  Namespace extends string,
  F extends FieldMap,
>(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  schema: AccountSchema<Namespace, F>,
  config: FetchAllBlubberAccountsConfig,
): Promise<MaybeBlubberAccount<StructOut<F>>[]> {
  const fetched = await fetchEncodedAccountsChunked(rpcOrClient, addresses, config);
  return fetched.map((maybe) => decodeBlubberAccount(maybe, schema, config));
}

/**
 * Fetches a batch of accounts via chunked `getMultipleAccounts` (100 addresses per RPC call),
 * asserting every requested account exists and enforcing owner and non-executable guards before decoding.
 */
export async function fetchAllBlubberAccounts<
  Namespace extends string,
  F extends FieldMap,
>(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  schema: AccountSchema<Namespace, F>,
  config: FetchAllBlubberAccountsConfig,
): Promise<BlubberAccount<StructOut<F>>[]> {
  const fetched = await fetchEncodedAccountsChunked(rpcOrClient, addresses, config);
  assertAccountsExist(fetched);
  return fetched.map((encoded) => decodeBlubberAccount(encoded, schema, config));
}

const toEncodedAccount = (
  address: KitAddress,
  info: {
    readonly data: readonly [string, ...unknown[]];
    readonly executable: boolean;
    readonly lamports: EncodedAccount['lamports'];
    readonly owner: KitAddress;
    readonly space: EncodedAccount['space'];
  },
): EncodedAccount => ({
  address,
  data: BASE64_ENCODER.encode(info.data[0]),
  executable: info.executable,
  lamports: info.lamports,
  programAddress: info.owner,
  space: info.space,
});

/**
 * Fetches only the contiguous fixed-width prefix (`dataSlice: schema.fixedPrefixDataSlice`) for an arbitrary
 * list of account addresses via chunked `getMultipleAccounts` batches (100 addresses per RPC call).
 *
 * Returns `MaybeBlubberAccount[]` with `{ address, exists: false }` for missing accounts (unlike
 * `fetchAllBlubberAccounts`, which throws if any requested account is missing).
 */
export async function fetchAllBlubberFixedPrefixes<
  Namespace extends string,
  F extends FieldMap,
>(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  schema: AccountSchema<Namespace, F>,
  config: FetchAllBlubberAccountsConfig,
): Promise<MaybeBlubberAccount<FixedFieldsOut<F>>[]> {
  config.abortSignal?.throwIfAborted();
  const rpc = unwrapRpc(rpcOrClient);
  const addrs = addresses.map(unwrapAddress);
  const rpcCfg: {
    encoding: 'base64';
    dataSlice: DataSlice;
    commitment?: Commitment;
    minContextSlot?: Slot;
  } = { encoding: 'base64', dataSlice: schema.fixedPrefixDataSlice };
  if (config.commitment !== undefined) rpcCfg.commitment = config.commitment;
  if (config.minContextSlot !== undefined) rpcCfg.minContextSlot = config.minContextSlot;
  const sendOpts = config.abortSignal !== undefined ? { abortSignal: config.abortSignal } : undefined;
  const out: MaybeBlubberAccount<FixedFieldsOut<F>>[] = [];
  for (let i = 0; i < addrs.length; i += 100) {
    const batch = addrs.slice(i, i + 100);
    const { value } = await rpc.getMultipleAccounts(batch, rpcCfg).send(sendOpts);
    for (let j = 0; j < batch.length; j++) {
      const info = value[j];
      const addr = batch[j]!;
      out.push(
        !info
          ? { address: addr, exists: false }
          : {
              ...decodeBlubberFixedPrefix(toEncodedAccount(addr, info), schema, config),
              exists: true,
            },
      );
    }
  }
  return out;
}

/** Fetches a batch of mixed-type accounts via chunked `getMultipleAccounts` and decodes them with a `b.registry(...)`. */
export async function fetchAllMaybeBlubberRegistryAccounts<const A extends readonly AnyAccountSchema[]>(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  reg: AccountRegistry<A>,
  config: FetchAllBlubberAccountsConfig,
): Promise<MaybeBlubberRegistryAccount<A>[]> {
  const fetched = await fetchEncodedAccountsChunked(rpcOrClient, addresses, config);
  return fetched.map((maybe) => decodeBlubberRegistryAccount(maybe, reg, config));
}

/**
 * Fetches a batch of mixed-type accounts via chunked `getMultipleAccounts`, asserting every requested account exists
 * before decoding through `b.registry(...)`.
 */
export async function fetchAllBlubberRegistryAccounts<const A extends readonly AnyAccountSchema[]>(
  rpcOrClient: RpcOrClient<GetMultipleAccountsApi>,
  addresses: readonly AddressLike[],
  reg: AccountRegistry<A>,
  config: FetchAllBlubberAccountsConfig,
): Promise<BlubberRegistryAccount<A>[]> {
  const fetched = await fetchEncodedAccountsChunked(rpcOrClient, addresses, config);
  assertAccountsExist(fetched);
  return fetched.map((encoded) => decodeBlubberRegistryAccount(encoded, reg, config));
}

async function fetchProgramEncodedRows(
  rpcOrClient: RpcOrClient<GetProgramAccountsApi>,
  programAddress: KitAddress,
  filters: readonly GetProgramAccountsMemcmpFilter[] | undefined,
  dataSlice: DataSlice | undefined,
  config: {
    readonly abortSignal?: AbortSignal;
    readonly commitment?: Commitment;
    readonly minContextSlot?: Slot;
  } | undefined,
): Promise<EncodedAccount[]> {
  const rpcConfig: {
    encoding: 'base64';
    filters?: readonly GetProgramAccountsMemcmpFilter[];
    dataSlice?: DataSlice;
    commitment?: Commitment;
    minContextSlot?: Slot;
  } = { encoding: 'base64' };
  if (filters && filters.length > 0) rpcConfig.filters = filters;
  if (dataSlice !== undefined) rpcConfig.dataSlice = dataSlice;
  if (config?.commitment !== undefined) rpcConfig.commitment = config.commitment;
  if (config?.minContextSlot !== undefined) rpcConfig.minContextSlot = config.minContextSlot;

  const sendOpts = config?.abortSignal !== undefined ? { abortSignal: config.abortSignal } : undefined;
  const rows = await unwrapRpc(rpcOrClient).getProgramAccounts(programAddress, rpcConfig).send(sendOpts);

  return rows.map((row) => toEncodedAccount(row.pubkey, row.account));
}

/**
 * Fetches all accounts owned by `programAddress` matching `schema`'s discriminator and optional `where` / `filters`.
 */
export async function fetchProgramBlubberAccounts<
  Namespace extends string,
  F extends FieldMap,
>(
  rpcOrClient: RpcOrClient<GetProgramAccountsApi>,
  programAddress: AddressLike,
  schema: AccountSchema<Namespace, F>,
  config?: FetchProgramBlubberAccountsConfig<F>,
): Promise<BlubberAccount<StructOut<F>>[]> {
  const expectedProgram = unwrapAddress(programAddress);
  const filters: GetProgramAccountsMemcmpFilter[] = [
    ...schema.memcmpFilters(config?.where),
    ...(config?.filters ?? []),
  ];
  const encodedRows = await fetchProgramEncodedRows(rpcOrClient, expectedProgram, filters, undefined, config);
  const decodeCfg: DecodeBlubberAccountConfig = {
    programAddress: expectedProgram,
    ...(config?.maxDepth !== undefined ? { maxDepth: config.maxDepth } : {}),
  };
  return encodedRows.map((encoded) => decodeBlubberAccount(encoded, schema, decodeCfg));
}

/**
 * Fetches only the contiguous fixed-width prefix (`dataSlice: schema.fixedPrefixDataSlice`) of all matching
 * accounts owned by `programAddress`, avoiding downloading large trailing variable-length fields over RPC.
 */
export async function fetchProgramBlubberFixedPrefixes<
  Namespace extends string,
  F extends FieldMap,
>(
  rpcOrClient: RpcOrClient<GetProgramAccountsApi>,
  programAddress: AddressLike,
  schema: AccountSchema<Namespace, F>,
  config?: FetchProgramBlubberAccountsConfig<F>,
): Promise<BlubberAccount<FixedFieldsOut<F>>[]> {
  const expectedProgram = unwrapAddress(programAddress);
  const filters: GetProgramAccountsMemcmpFilter[] = [
    ...schema.memcmpFilters(config?.where),
    ...(config?.filters ?? []),
  ];
  const encodedRows = await fetchProgramEncodedRows(
    rpcOrClient,
    expectedProgram,
    filters,
    schema.fixedPrefixDataSlice,
    config,
  );
  const decodeCfg: DecodeBlubberAccountConfig = {
    programAddress: expectedProgram,
    ...(config?.maxDepth !== undefined ? { maxDepth: config.maxDepth } : {}),
  };
  return encodedRows.map((encoded) => decodeBlubberFixedPrefix(encoded, schema, decodeCfg));
}

/**
 * Fetches all accounts owned by `programAddress` and dispatch-decodes them through a `b.registry(...)`.
 * Set `onUnknown: 'skip'` to ignore accounts whose discriminator is not registered (default `'throw'`).
 */
export async function fetchProgramBlubberRegistryAccounts<const A extends readonly AnyAccountSchema[]>(
  rpcOrClient: RpcOrClient<GetProgramAccountsApi>,
  programAddress: AddressLike,
  reg: AccountRegistry<A>,
  config?: FetchProgramBlubberRegistryAccountsConfig,
): Promise<BlubberRegistryAccount<A>[]> {
  const expectedProgram = unwrapAddress(programAddress);
  const encodedRows = await fetchProgramEncodedRows(rpcOrClient, expectedProgram, config?.filters, undefined, config);
  const decodeCfg: DecodeBlubberAccountConfig = {
    programAddress: expectedProgram,
    ...(config?.maxDepth !== undefined ? { maxDepth: config.maxDepth } : {}),
  };
  const onUnknown = config?.onUnknown ?? 'throw';
  const out: BlubberRegistryAccount<A>[] = [];
  for (const encoded of encodedRows) {
    if (onUnknown === 'skip' && reg.identify(encoded.data) === null) continue;
    out.push(decodeBlubberRegistryAccount(encoded, reg, decodeCfg));
  }
  return out;
}
