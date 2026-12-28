const ERROR_NAMES =
  'Truncated Discriminator UsedLength ArithmeticOverflow InvalidBoundary InvalidBool InvalidUtf8 InvalidTag UnsortedKeys DuplicateKey IndexOutOfBounds MissingKey MissingValue Utf8Boundary Capacity Allocation DepthExceeded WrongOwner NotWritable BorrowConflict GrowthLimit RentShortfall Unauthorized InvalidPayer DuplicateAccount AlreadyInitialized Closed   InvalidSchema WrongVariant InvalidFloat InvalidPadding DuplicateIndex UnsupportedVersion InvalidFlags CpiLocked PageCapacity'.split(
    ' ',
  ) as readonly (BlubberErrorKind | '')[];

/** Map of symbolic Blubber error names to their numeric `0xB101`..`0xB126` codes. */
export interface BlubberErrorCodeMap {
  readonly Truncated: 0xb101; readonly Discriminator: 0xb102; readonly UsedLength: 0xb103; readonly ArithmeticOverflow: 0xb104;
  readonly InvalidBoundary: 0xb105; readonly InvalidBool: 0xb106; readonly InvalidUtf8: 0xb107; readonly InvalidTag: 0xb108;
  readonly UnsortedKeys: 0xb109; readonly DuplicateKey: 0xb10a; readonly IndexOutOfBounds: 0xb10b; readonly MissingKey: 0xb10c;
  readonly MissingValue: 0xb10d; readonly Utf8Boundary: 0xb10e; readonly Capacity: 0xb10f; readonly Allocation: 0xb110;
  readonly DepthExceeded: 0xb111; readonly WrongOwner: 0xb112; readonly NotWritable: 0xb113; readonly BorrowConflict: 0xb114;
  readonly GrowthLimit: 0xb115; readonly RentShortfall: 0xb116; readonly Unauthorized: 0xb117; readonly InvalidPayer: 0xb118;
  readonly DuplicateAccount: 0xb119; readonly AlreadyInitialized: 0xb11a; readonly Closed: 0xb11b;
  readonly InvalidSchema: 0xb11e; readonly WrongVariant: 0xb11f; readonly InvalidFloat: 0xb120; readonly InvalidPadding: 0xb121;
  readonly DuplicateIndex: 0xb122; readonly UnsupportedVersion: 0xb123; readonly InvalidFlags: 0xb124; readonly CpiLocked: 0xb125;
  readonly PageCapacity: 0xb126;
}
/** Symbolic Blubber error kind mirroring `blubber_core::ErrorKind`. */
export type BlubberErrorKind = keyof BlubberErrorCodeMap;
/** Numeric Solana `ProgramError::Custom(code)` error codes matching `blubber_core::ErrorKind` (`0xB101`..`0xB126`). */
export const BlubberErrorCode: BlubberErrorCodeMap = /* @__PURE__ */ Object.fromEntries(
  ERROR_NAMES.flatMap((k, i) => (k ? [[k, 0xb101 + i]] : [])),
) as unknown as BlubberErrorCodeMap;
/** Single segment in a structured schema error path (field name or collection index). */
export type PathSegment = string | number;

/** Format a structured `BlubberError.path` as a JSONPath-like string. */
export const formatPath = (path: readonly PathSegment[]): string =>
  path.reduce<string>((o, s) => o + (typeof s === 'number' ? `[${s}]` : /^[A-Z_$][\w$]*$/i.test(s) ? `.${s}` : `[${JSON.stringify(s)}]`), '$');

const fmt = (k: BlubberErrorKind, o: number | null, p: readonly PathSegment[], d?: string): string =>
  `${k} (0x${BlubberErrorCode[k].toString(16).toUpperCase()})${o === null ? '' : ` @${o}`}${p.length ? ` at ${formatPath(p)}` : ''}${d ? `: ${d}` : ''}`;

/** Error thrown by `blubber-client` with exact `(kind, code, offset)` parity against `blubber-core`. */
export class BlubberError extends Error {
  readonly name!: 'BlubberError';
  readonly kind!: BlubberErrorKind;
  readonly code!: BlubberErrorCodeMap[BlubberErrorKind];
  readonly offset!: number | null;
  readonly path!: readonly PathSegment[];
  readonly detail: string | undefined;

  constructor(kind: BlubberErrorKind | number, offset: number | null = null, detail?: string, path: readonly PathSegment[] = []) {
    const r = typeof kind === 'number' ? errorKindFromCustomCode(kind >= 0xb101 ? kind : 0xb100 + kind) : Object.hasOwn(BlubberErrorCode, kind) ? kind : null;
    if (!r) throw new RangeError(String(kind));
    super(fmt(r, offset, path, detail));
    Object.assign(this, { name: 'BlubberError', kind: r, code: BlubberErrorCode[r], offset, path: [...path], detail });
  }
}

/** Prepend parent path segment(s) while unwinding, preserving the original stack trace. */
export function prependErrorPath(e: unknown, ...segs: (PathSegment | undefined)[]): never {
  if (e instanceof BlubberError) {
    const p = e.path as PathSegment[];
    for (let i = segs.length; i--; ) if (segs[i] != null) p.unshift(segs[i]!);
    e.message = fmt(e.kind, e.offset, p, e.detail);
  }
  throw e;
}

/** Type guard narrowing an unknown error to `BlubberError` (optionally matching a specific `kind`). */
export const isBlubberError = (e: unknown, k?: BlubberErrorKind): e is BlubberError => e instanceof BlubberError && (!k || e.kind === k);
/** Convert an on-chain Solana `ProgramError::Custom(code)` (`0xB101`..`0xB126`) back to its symbolic name. */
export const errorKindFromCustomCode = (code: number): BlubberErrorKind | null => ERROR_NAMES[code - 0xb101] || null;
