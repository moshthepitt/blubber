const ERROR_NAMES =
  'Truncated Discriminator UsedLength ArithmeticOverflow InvalidBoundary InvalidBool InvalidUtf8 InvalidTag UnsortedKeys DuplicateKey IndexOutOfBounds MissingKey MissingValue Utf8Boundary Capacity Allocation DepthExceeded WrongOwner NotWritable BorrowConflict GrowthLimit RentShortfall Unauthorized InvalidPayer DuplicateAccount AlreadyInitialized Closed   InvalidSchema WrongVariant InvalidFloat InvalidPadding DuplicateIndex'.split(
    ' ',
  ) as readonly (BlubberErrorKind | '')[];

/** Map of symbolic Blubber error names to their numeric `0xB101`..`0xB122` codes. */
export interface BlubberErrorCodeMap {
  readonly Truncated: 0xb101;
  readonly Discriminator: 0xb102;
  readonly UsedLength: 0xb103;
  readonly ArithmeticOverflow: 0xb104;
  readonly InvalidBoundary: 0xb105;
  readonly InvalidBool: 0xb106;
  readonly InvalidUtf8: 0xb107;
  readonly InvalidTag: 0xb108;
  readonly UnsortedKeys: 0xb109;
  readonly DuplicateKey: 0xb10a;
  readonly IndexOutOfBounds: 0xb10b;
  readonly MissingKey: 0xb10c;
  readonly MissingValue: 0xb10d;
  readonly Utf8Boundary: 0xb10e;
  readonly Capacity: 0xb10f;
  readonly Allocation: 0xb110;
  readonly DepthExceeded: 0xb111;
  readonly WrongOwner: 0xb112;
  readonly NotWritable: 0xb113;
  readonly BorrowConflict: 0xb114;
  readonly GrowthLimit: 0xb115;
  readonly RentShortfall: 0xb116;
  readonly Unauthorized: 0xb117;
  readonly InvalidPayer: 0xb118;
  readonly DuplicateAccount: 0xb119;
  readonly AlreadyInitialized: 0xb11a;
  readonly Closed: 0xb11b;
  readonly InvalidSchema: 0xb11e;
  readonly WrongVariant: 0xb11f;
  readonly InvalidFloat: 0xb120;
  readonly InvalidPadding: 0xb121;
  readonly DuplicateIndex: 0xb122;
}

/** Symbolic Blubber error kind mirroring `blubber_core::ErrorKind`. */
export type BlubberErrorKind = keyof BlubberErrorCodeMap;

/** Numeric Solana `ProgramError::Custom(code)` error codes matching `blubber_core::ErrorKind` (`0xB101`..`0xB122`). */
export const BlubberErrorCode: BlubberErrorCodeMap = /* @__PURE__ */ Object.fromEntries(
  ERROR_NAMES.flatMap((kind, index) => (kind ? [[kind, 0xb101 + index]] : [])),
) as unknown as BlubberErrorCodeMap;

/** Single segment in a structured schema error path (field name or collection index). */
export type PathSegment = string | number;

/** Format a structured `BlubberError.path` as a JSONPath-like string (for example `$.balances[2][1]`). */
export const formatPath = (path: readonly PathSegment[]): string =>
  path.reduce<string>(
    (out, seg) =>
      out +
      (typeof seg === 'number'
        ? `[${seg}]`
        : /^[A-Z_$][\w$]*$/i.test(seg)
          ? `.${seg}`
          : `[${JSON.stringify(seg)}]`),
    '$',
  );

const formatMessage = (
  kind: BlubberErrorKind,
  offset: number | null,
  path: readonly PathSegment[],
  detail: string | undefined,
): string =>
  `${kind} (0x${BlubberErrorCode[kind].toString(16).toUpperCase()})${offset === null ? '' : ` @${offset}`}${path.length ? ` at ${formatPath(path)}` : ''}${detail ? `: ${detail}` : ''}`;

/**
 * Error thrown by `blubber-client` with exact `(kind, code, offset)` parity against `blubber-core`,
 * plus structured `path` and human-readable `detail` diagnostics.
 */
export class BlubberError extends Error {
  readonly name!: 'BlubberError';
  readonly kind!: BlubberErrorKind;
  readonly code!: BlubberErrorCodeMap[BlubberErrorKind];
  readonly offset!: number | null;
  readonly path!: readonly PathSegment[];
  readonly detail: string | undefined;

  constructor(
    kind: BlubberErrorKind | number,
    offset: number | null = null,
    detail?: string,
    path: readonly PathSegment[] = [],
  ) {
    const resolved =
      typeof kind === 'number'
        ? errorKindFromCustomCode(kind >= 0xb101 ? kind : 0xb100 + kind)
        : Object.hasOwn(BlubberErrorCode, kind)
          ? kind
          : null;
    if (!resolved) throw new RangeError(`Invalid BlubberError kind: ${String(kind)}`);
    super(formatMessage(resolved, offset, path, detail));
    Object.assign(this, { name: 'BlubberError', kind: resolved, code: BlubberErrorCode[resolved], offset, path: path.slice(), detail });
  }
}

/** Cold-path helper: prepend parent path segment(s) while unwinding, preserving the original stack trace. */
export function prependErrorPath(error: unknown, ...segments: (PathSegment | undefined)[]): never {
  if (error instanceof BlubberError) {
    const path = error.path as PathSegment[];
    for (let i = segments.length; i--; ) if (segments[i] != null) path.unshift(segments[i]!);
    error.message = formatMessage(error.kind, error.offset, path, error.detail);
  }
  throw error;
}

export const withPath = <T>(fn: () => T, seg?: PathSegment): T => {
  try {
    return fn();
  } catch (e) {
    prependErrorPath(e, seg);
  }
};

/** Type guard that narrows an unknown error to `BlubberError` (optionally matching a specific `kind`). */
export const isBlubberError = (error: unknown, kind?: BlubberErrorKind): error is BlubberError =>
  error instanceof BlubberError && (!kind || error.kind === kind);

/** Convert an on-chain Solana `ProgramError::Custom(code)` (`0xB101`..`0xB122`) back to its symbolic name. */
export const errorKindFromCustomCode = (code: number): BlubberErrorKind | null =>
  ERROR_NAMES[code - 0xb101] || null;
