//! Stable faults and lossless SDK error conversions on their canonical domain.

use blubber::{Error, ErrorKind};
use solana_program_error::ProgramError;

const KINDS: [(ErrorKind, u16); 32] = [
    (ErrorKind::Truncated, 1),
    (ErrorKind::Discriminator, 2),
    (ErrorKind::UsedLength, 3),
    (ErrorKind::ArithmeticOverflow, 4),
    (ErrorKind::InvalidBoundary, 5),
    (ErrorKind::InvalidBool, 6),
    (ErrorKind::InvalidUtf8, 7),
    (ErrorKind::InvalidTag, 8),
    (ErrorKind::UnsortedKeys, 9),
    (ErrorKind::DuplicateKey, 10),
    (ErrorKind::IndexOutOfBounds, 11),
    (ErrorKind::MissingKey, 12),
    (ErrorKind::MissingValue, 13),
    (ErrorKind::Utf8Boundary, 14),
    (ErrorKind::Capacity, 15),
    (ErrorKind::Allocation, 16),
    (ErrorKind::DepthExceeded, 17),
    (ErrorKind::WrongOwner, 18),
    (ErrorKind::NotWritable, 19),
    (ErrorKind::BorrowConflict, 20),
    (ErrorKind::GrowthLimit, 21),
    (ErrorKind::RentShortfall, 22),
    (ErrorKind::Unauthorized, 23),
    (ErrorKind::InvalidPayer, 24),
    (ErrorKind::DuplicateAccount, 25),
    (ErrorKind::AlreadyInitialized, 26),
    (ErrorKind::Closed, 27),
    (ErrorKind::InvalidSchema, 30),
    (ErrorKind::WrongVariant, 31),
    (ErrorKind::InvalidFloat, 32),
    (ErrorKind::InvalidPadding, 33),
    (ErrorKind::DuplicateIndex, 34),
];

#[kani::proof]
#[kani::unwind(2)]
fn error_codes_faults() {
    let a: usize = kani::any();
    let b: usize = kani::any();
    kani::assume(a < KINDS.len() && b < KINDS.len());
    let offset: u32 = kani::any();
    let (kind_a, disc_a) = KINDS[a];
    let (kind_b, _) = KINDS[b];
    let error = Error::new(kind_a, offset);
    assert_eq!(kind_a as u16, disc_a);
    assert_eq!(error.custom_code(), Some(0xB100 + u32::from(disc_a)));
    assert_eq!(
        error.custom_code() == Error::from(kind_b).custom_code(),
        a == b
    );
    let expected = match (offset, disc_a) {
        (Error::NO_OFFSET, 18) => ProgramError::InvalidAccountOwner,
        (Error::NO_OFFSET, 20) => ProgramError::AccountBorrowFailed,
        (Error::NO_OFFSET, 21) => ProgramError::InvalidRealloc,
        (Error::NO_OFFSET, 22) => ProgramError::AccountNotRentExempt,
        (Error::NO_OFFSET, 26) => ProgramError::AccountAlreadyInitialized,
        _ => ProgramError::Custom(0xB100 + u32::from(disc_a)),
    };
    assert_eq!(ProgramError::from(error), expected);
    assert_eq!(Error::from(kind_a), Error::new(kind_a, Error::NO_OFFSET));
    kani::cover!(a == 31, "last stable fault included");
}

#[kani::proof]
fn error_codes_program() {
    let custom: u32 = kani::any();
    let sdk = ProgramError::Custom(custom);
    let error = Error::from(sdk.clone());
    assert_eq!(
        error,
        Error::Program {
            code: if custom == 0 {
                1u64 << 32
            } else {
                custom as u64
            }
        }
    );
    assert_eq!(ProgramError::from(error), sdk);
    // All native variants are selected by the full SDK canonical u64 range.
    let native: u64 = kani::any();
    kani::assume((2..=26).contains(&native));
    let code = native << 32;
    let sdk = ProgramError::from(code);
    assert_eq!(Error::from(sdk.clone()), Error::Program { code });
    assert_eq!(ProgramError::from(Error::from(sdk.clone())), sdk);
    assert_eq!(u64::from(ProgramError::from(code)), code);
    // An arbitrary stored u64 stays intact in Blubber; SDK decoding has its
    // own fallback for noncanonical codes, so arbitrary SDK bijection is false.
    let code: u64 = kani::any();
    let base: u32 = kani::any();
    assert_eq!(Error::Program { code }.custom_code(), None);
    assert_eq!(
        Error::Program { code }.rebase(base),
        Error::Program { code }
    );
    kani::cover!(custom == 0, "custom zero sentinel");
    kani::cover!(custom != 0, "nonzero custom error");
    kani::cover!(native == 26, "upper native ProgramError bound");
}

#[kani::proof]
fn error_codes_rebase() {
    let offset: u32 = kani::any();
    let base: u32 = kani::any();
    let error = Error::new(ErrorKind::InvalidBoundary, offset);
    let sum = offset as u64 + base as u64;
    let expected = if offset == Error::NO_OFFSET {
        error
    } else if sum >= u32::MAX as u64 {
        ErrorKind::ArithmeticOverflow.into()
    } else {
        Error::new(ErrorKind::InvalidBoundary, sum as u32)
    };
    assert_eq!(error.rebase(base), expected);
    kani::cover!(offset == Error::NO_OFFSET, "no-offset preserved");
    kani::cover!(
        offset != Error::NO_OFFSET && sum >= u32::MAX as u64,
        "rebase overflow"
    );
    kani::cover!(
        offset != Error::NO_OFFSET && sum < u32::MAX as u64,
        "normal rebase"
    );
}
