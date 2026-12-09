export interface BlubberErrorCodeMap {
  readonly Truncated: 0xb101; readonly Discriminator: 0xb102; readonly UsedLength: 0xb103;
  readonly ArithmeticOverflow: 0xb104; readonly InvalidBoundary: 0xb105; readonly InvalidBool: 0xb106;
  readonly InvalidUtf8: 0xb107; readonly InvalidTag: 0xb108; readonly UnsortedKeys: 0xb109;
  readonly DuplicateKey: 0xb10a; readonly IndexOutOfBounds: 0xb10b; readonly MissingKey: 0xb10c;
  readonly MissingValue: 0xb10d; readonly Utf8Boundary: 0xb10e; readonly Capacity: 0xb10f;
  readonly Allocation: 0xb110; readonly DepthExceeded: 0xb111; readonly WrongOwner: 0xb112;
  readonly NotWritable: 0xb113; readonly BorrowConflict: 0xb114; readonly GrowthLimit: 0xb115;
  readonly RentShortfall: 0xb116; readonly Unauthorized: 0xb117; readonly InvalidPayer: 0xb118;
  readonly DuplicateAccount: 0xb119; readonly AlreadyInitialized: 0xb11a; readonly Closed: 0xb11b;
  readonly Poisoned: 0xb11c; readonly InvalidPlan: 0xb11d; readonly InvalidSchema: 0xb11e;
  readonly WrongVariant: 0xb11f; readonly InvalidFloat: 0xb120; readonly InvalidPadding: 0xb121;
}

export type BlubberErrorKind = keyof BlubberErrorCodeMap;

const KINDS = (
  'Truncated Discriminator UsedLength ArithmeticOverflow InvalidBoundary InvalidBool InvalidUtf8 ' +
  'InvalidTag UnsortedKeys DuplicateKey IndexOutOfBounds MissingKey MissingValue Utf8Boundary ' +
  'Capacity Allocation DepthExceeded WrongOwner NotWritable BorrowConflict GrowthLimit ' +
  'RentShortfall Unauthorized InvalidPayer DuplicateAccount AlreadyInitialized Closed Poisoned ' +
  'InvalidPlan InvalidSchema WrongVariant InvalidFloat InvalidPadding'
).split(' ') as BlubberErrorKind[];

export const BlubberErrorCode = Object.fromEntries(KINDS.map((k, i) => [k, 0xb101 + i])) as unknown as BlubberErrorCodeMap;

export class BlubberError extends Error {
  declare readonly name: 'BlubberError';
  declare readonly kind: BlubberErrorKind;
  declare readonly code: number;
  declare readonly offset: number | null;
  constructor(kind: BlubberErrorKind, offset: number | null = null, detail?: string) {
    const code = BlubberErrorCode[kind];
    super(`${kind} (0x${code.toString(16).toUpperCase()})${offset === null ? '' : ` @${offset}`}${detail ? `: ${detail}` : ''}`);
    Object.assign(this, { name: 'BlubberError', kind, code, offset });
  }
}

export const isBlubberError = (e: unknown, k?: BlubberErrorKind): e is BlubberError =>
  e instanceof BlubberError && (k === undefined || e.kind === k);

export const errorKindFromCustomCode = (c: number): BlubberErrorKind | null =>
  Number.isSafeInteger(c) ? (KINDS[c - 0xb101] ?? null) : null;
