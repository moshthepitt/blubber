//! Stable, allocation-free errors and relative-offset framing.

// Verus generates undocumented ghost enum accessors. Erased Rust retains the
// workspace's missing_docs deny lint for every public runtime item.
#![cfg_attr(verus_only, allow(missing_docs))]

use vstd::prelude::*;

verus! {

/// A wire-format fault or a preserved SDK error code.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A Blubber fault at a byte offset, or [`Error::NO_OFFSET`].
    Fault {
        /// The stable fault category.
        kind: ErrorKind,
        /// The first offending byte relative to the supplied region.
        offset: u32,
    },
    /// The full SDK representation, including native program errors.
    Program {
        /// The SDK's lossless error representation.
        code: u64,
    },
}

/// Stable fault discriminants; adapter custom codes are `0xB100 + kind`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ErrorKind {
    /// A required header or value extends beyond the supplied bytes.
    Truncated = 1,
    /// The account discriminator differs from the expected schema.
    Discriminator = 2,
    /// The stored used length is invalid.
    UsedLength = 3,
    /// A size, product, delta, or offset is not representable.
    ArithmeticOverflow = 4,
    /// A region boundary is outside its parent or out of order.
    InvalidBoundary = 5,
    /// A boolean byte is neither zero nor one.
    InvalidBool = 6,
    /// A string contains invalid UTF-8.
    InvalidUtf8 = 7,
    /// An option or enum tag is invalid.
    InvalidTag = 8,
    /// Map keys descend in wire order.
    UnsortedKeys = 9,
    /// Adjacent map keys are equal.
    DuplicateKey = 10,
    /// An API index is outside the collection.
    IndexOutOfBounds = 11,
    /// A requested map key is absent.
    MissingKey = 12,
    /// A string edit splits a UTF-8 code point.
    Utf8Boundary = 13,
    /// The backing storage has insufficient capacity.
    Capacity = 14,
    /// The schema or selected path exceeds the depth budget.
    DepthExceeded = 15,
    /// The account belongs to another program.
    WrongOwner = 16,
    /// An account required for mutation is read-only.
    NotWritable = 17,
    /// An outstanding runtime borrow conflicts with this operation.
    BorrowConflict = 18,
    /// Account growth exceeds the permitted window.
    GrowthLimit = 19,
    /// Available lamports cannot cover rent.
    RentShortfall = 20,
    /// The program has not authorized the requested action.
    Unauthorized = 21,
    /// A top-up payer fails its preflight checks.
    InvalidPayer = 22,
    /// Accounts that must be distinct share an address.
    DuplicateAccount = 23,
    /// Initialization was requested for an initialized account.
    AlreadyInitialized = 24,
    /// The root or account is closed.
    Closed = 25,
    /// A descriptor violates the schema construction rules.
    InvalidSchema = 26,
    /// A mutable projection requested a different admitted enum variant.
    WrongVariant = 27,
    /// A floating-point encoding uses a non-canonical NaN payload.
    InvalidFloat = 28,
    /// Inactive zero-padding bytes in a fixed-width tagged value contain a nonzero byte.
    InvalidPadding = 29,
    /// Two or more requested indices or keys in a disjoint mutable borrow refer to the same element.
    DuplicateIndex = 30,
    /// The account header wire format version is not supported.
    UnsupportedVersion = 31,
    /// The account header flags byte contains reserved or invalid bits.
    InvalidFlags = 32,
    /// The account is currently locked by an in-flight CPI reentrancy guard.
    CpiLocked = 33,
}

/// The result of a checked Blubber operation.
pub type Result<T> = core::result::Result<T, Error>;

/// A diagnostic is unlocated or lies in the closed interval of a region.
/// Truncation may identify the region's end, including an empty region.
pub open spec fn fault_within(error: Error, length: nat) -> bool {
    match error {
        Error::Fault { offset, .. } => offset == u32::MAX || offset <= length,
        Error::Program { .. } => false,
    }
}

impl Error {
    /// Sentinel for faults with no meaningful byte location.
    pub const NO_OFFSET: u32 = u32::MAX;

    /// Constructs a fault without allocating or formatting.
    pub const fn new(kind: ErrorKind, offset: u32) -> (result: Self)
        ensures result == (Error::Fault { kind, offset }),
        no_unwind
    {
        Self::Fault { kind, offset }
    }

    /// Returns the reserved adapter custom code for a fault.
    ///
    /// Program errors retain their full `u64` representation and return `None`.
    pub const fn custom_code(self) -> (result: Option<u32>)
        ensures result == match self {
            Error::Fault { kind, .. } => Some((0xB100 + kind as u32) as u32),
            Error::Program { .. } => None,
        },
    {
        match self {
            Self::Fault { kind, .. } => Some(0xB100 + kind as u32),
            Self::Program { .. } => None,
        }
    }

    /// Adds a region base once to a relative fault offset.
    ///
    /// Preserves program codes and [`Self::NO_OFFSET`]. An unrepresentable sum
    /// becomes `ArithmeticOverflow` without an offset. A sum equal to the
    /// sentinel is also rejected: it cannot identify a byte in a `u32` region.
    pub const fn rebase(self, base: u32) -> (result: Self)
        ensures result == match self {
            Error::Fault { kind, offset } => {
                if offset == u32::MAX { self }
                else if offset as int + base < u32::MAX {
                    Error::Fault { kind, offset: (offset + base) as u32 }
                } else {
                    Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: u32::MAX }
                }
            },
            Error::Program { .. } => self,
        },
        no_unwind
    {
        match self {
            Self::Fault { kind, offset } => {
                if offset == Self::NO_OFFSET {
                    self
                } else {
                    match offset.checked_add(base) {
                        Some(absolute) => {
                            if absolute == Self::NO_OFFSET {
                                Self::new(ErrorKind::ArithmeticOverflow, Self::NO_OFFSET)
                            } else {
                                Self::new(kind, absolute)
                            }
                        },
                        None => Self::new(ErrorKind::ArithmeticOverflow, Self::NO_OFFSET),
                    }
                }
            },
            Self::Program { .. } => self,
        }
    }
}

#[cfg(verus_only)]
impl vstd::std_specs::convert::FromSpecImpl<ErrorKind> for Error {
    open spec fn obeys_from_spec() -> bool { true }

    open spec fn from_spec(kind: ErrorKind) -> Self {
        Error::Fault { kind, offset: u32::MAX }
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> (result: Self)
        ensures result == (Error::Fault { kind, offset: u32::MAX }),
    {
        Self::new(kind, Self::NO_OFFSET)
    }
}

}

// Formatting is outside the verified kernel and runs only when requested.
impl core::fmt::Display for Error {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::Fault {
                kind,
                offset: Self::NO_OFFSET,
            } => write!(formatter, "{kind:?}"),
            Self::Fault { kind, offset } => write!(formatter, "{kind:?} at byte {offset}"),
            Self::Program { code } => write!(formatter, "program error {code}"),
        }
    }
}

impl core::error::Error for Error {}
