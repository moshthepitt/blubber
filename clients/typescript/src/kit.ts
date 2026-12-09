import {
  assertAccountExists,
  fetchEncodedAccount,
  fetchEncodedAccounts,
  getBase64Encoder,
  type Account,
  type Address as KitAddress,
  type Commitment,
  type EncodedAccount,
  type FetchAccountConfig,
  type FetchAccountsConfig,
  type GetAccountInfoApi,
  type GetMultipleAccountsApi,
  type GetProgramAccountsApi,
  type GetProgramAccountsMemcmpFilter,
  type Rpc,
  type Slot,
} from '@solana/kit';
import {
  BlubberError,
  type AccountSchema,
  type DecodeOptions,
  type FieldMap,
  type StructOut,
} from './index.js';

export interface BlubberAccountMeta {
  readonly usedLen: number;
  readonly storageLen: number;
  readonly spareLen: number;
}

export type BlubberAccount<
  TData extends object,
  TAddress extends string = string,
> = Account<TData, TAddress> & {
  readonly blubber: BlubberAccountMeta;
};

export type MaybeBlubberAccount<
  TData extends object,
  TAddress extends string = string,
> =
  | { readonly address: KitAddress<TAddress>; readonly exists: false }
  | (BlubberAccount<TData, TAddress> & { readonly exists: true });

export interface FetchBlubberAccountConfig extends FetchAccountConfig {
  /** Expected owning program address (enforces `WrongOwner` check). */
  readonly programAddress: KitAddress;
  readonly maxDepth?: number;
}

export interface FetchAllBlubberAccountsConfig extends FetchAccountsConfig {
  /** Expected owning program address (enforces `WrongOwner` check). */
  readonly programAddress: KitAddress;
  readonly maxDepth?: number;
}

export interface FetchProgramBlubberAccountsConfig {
  readonly abortSignal?: AbortSignal;
  readonly commitment?: Commitment;
  readonly minContextSlot?: Slot;
  /** Additional `memcmp` filters appended after the account discriminator filter. */
  readonly filters?: readonly GetProgramAccountsMemcmpFilter[];
  readonly maxDepth?: number;
}

const BASE64_ENCODER = getBase64Encoder();

function decodeOptsOf(maxDepth: number | undefined): DecodeOptions | undefined {
  return maxDepth === undefined ? undefined : { maxDepth };
}

function authenticateAndDecode<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string,
>(
  encoded: EncodedAccount<TAddress>,
  schema: AccountSchema<Namespace, F>,
  programAddress: KitAddress,
  maxDepth: number | undefined,
): BlubberAccount<StructOut<F>, TAddress> {
  if (encoded.programAddress !== programAddress) {
    throw new BlubberError(
      'WrongOwner',
      null,
      `expected owner ${programAddress}, got ${encoded.programAddress}`,
    );
  }
  if (encoded.executable) {
    throw new BlubberError('Unauthorized', null, 'executable accounts cannot be decoded as Blubber state');
  }
  const envelope = schema.decodeEnvelope(encoded.data, decodeOptsOf(maxDepth));
  return {
    address: encoded.address,
    executable: encoded.executable,
    lamports: encoded.lamports,
    programAddress: encoded.programAddress,
    space: encoded.space,
    data: envelope.data,
    blubber: {
      usedLen: envelope.usedLen,
      storageLen: envelope.storageLen,
      spareLen: envelope.spareLen,
    },
  };
}

function toFetchConfig(config: FetchAccountConfig): FetchAccountConfig {
  const out: FetchAccountConfig = {};
  if (config.abortSignal !== undefined) out.abortSignal = config.abortSignal;
  if (config.commitment !== undefined) out.commitment = config.commitment;
  if (config.minContextSlot !== undefined) out.minContextSlot = config.minContextSlot;
  return out;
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
  rpc: Rpc<GetAccountInfoApi>,
  address: KitAddress<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<MaybeBlubberAccount<StructOut<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(rpc, address, toFetchConfig(config));
  if (!maybe.exists) {
    return { address: maybe.address, exists: false };
  }
  const decoded = authenticateAndDecode(maybe, schema, config.programAddress, config.maxDepth);
  return { ...decoded, exists: true };
}

/**
 * Fetches an existing account via `@solana/kit`, throwing if missing, wrong owner, executable, or invalid Format 1.
 */
export async function fetchBlubberAccount<
  Namespace extends string,
  F extends FieldMap,
  TAddress extends string = string,
>(
  rpc: Rpc<GetAccountInfoApi>,
  address: KitAddress<TAddress>,
  schema: AccountSchema<Namespace, F>,
  config: FetchBlubberAccountConfig,
): Promise<BlubberAccount<StructOut<F>, TAddress>> {
  const maybe = await fetchEncodedAccount(rpc, address, toFetchConfig(config));
  assertAccountExists(maybe);
  return authenticateAndDecode(maybe, schema, config.programAddress, config.maxDepth);
}

/**
 * Fetches and decodes a batch of accounts via `getMultipleAccounts`, enforcing owner and non-executable guards.
 */
export async function fetchAllBlubberAccounts<
  Namespace extends string,
  F extends FieldMap,
>(
  rpc: Rpc<GetMultipleAccountsApi>,
  addresses: readonly KitAddress[],
  schema: AccountSchema<Namespace, F>,
  config: FetchAllBlubberAccountsConfig,
): Promise<MaybeBlubberAccount<StructOut<F>>[]> {
  const fetched = await fetchEncodedAccounts(rpc, [...addresses], toFetchConfig(config));
  return fetched.map((maybe) => {
    if (!maybe.exists) {
      return { address: maybe.address, exists: false };
    }
    const decoded = authenticateAndDecode(maybe, schema, config.programAddress, config.maxDepth);
    return { ...decoded, exists: true };
  });
}

/**
 * Fetches all accounts owned by `programAddress` matching `schema`'s discriminator `memcmp` filter.
 */
export async function fetchProgramBlubberAccounts<
  Namespace extends string,
  F extends FieldMap,
>(
  rpc: Rpc<GetProgramAccountsApi>,
  programAddress: KitAddress,
  schema: AccountSchema<Namespace, F>,
  config?: FetchProgramBlubberAccountsConfig,
): Promise<BlubberAccount<StructOut<F>>[]> {
  const filters: GetProgramAccountsMemcmpFilter[] = [
    schema.memcmp(),
    ...(config?.filters ?? []),
  ];
  const rpcConfig: {
    encoding: 'base64';
    filters: readonly GetProgramAccountsMemcmpFilter[];
    commitment?: Commitment;
    minContextSlot?: Slot;
  } = {
    encoding: 'base64',
    filters,
  };
  if (config?.commitment !== undefined) rpcConfig.commitment = config.commitment;
  if (config?.minContextSlot !== undefined) rpcConfig.minContextSlot = config.minContextSlot;

  const sendOpts =
    config?.abortSignal !== undefined ? { abortSignal: config.abortSignal } : undefined;
  const rows = await rpc.getProgramAccounts(programAddress, rpcConfig).send(sendOpts);

  return rows.map((row) => {
    const info = row.account;
    const data = BASE64_ENCODER.encode(info.data[0]);
    const encoded: EncodedAccount = {
      address: row.pubkey,
      data,
      executable: info.executable,
      lamports: info.lamports,
      programAddress: info.owner,
      space: info.space,
    };
    return authenticateAndDecode(encoded, schema, programAddress, config?.maxDepth);
  });
}
