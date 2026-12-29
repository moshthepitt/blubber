//! Stable v0.7 faults (all 33 contiguous variants) and lossless SDK error conversions.

use blubber::{Error, ErrorKind};
use solana_program_error::ProgramError;

const KINDS: [(ErrorKind, u16); 33] = [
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
    (ErrorKind::Utf8Boundary, 13),
    (ErrorKind::Capacity, 14),
    (ErrorKind::DepthExceeded, 15),
    (ErrorKind::WrongOwner, 16),
    (ErrorKind::NotWritable, 17),
    (ErrorKind::BorrowConflict, 18),
    (ErrorKind::GrowthLimit, 19),
    (ErrorKind::RentShortfall, 20),
    (ErrorKind::Unauthorized, 21),
    (ErrorKind::InvalidPayer, 22),
    (ErrorKind::DuplicateAccount, 23),
    (ErrorKind::AlreadyInitialized, 24),
    (ErrorKind::Closed, 25),
    (ErrorKind::InvalidSchema, 26),
    (ErrorKind::WrongVariant, 27),
    (ErrorKind::InvalidFloat, 28),
    (ErrorKind::InvalidPadding, 29),
    (ErrorKind::DuplicateIndex, 30),
    (ErrorKind::UnsupportedVersion, 31),
    (ErrorKind::InvalidFlags, 32),
    (ErrorKind::CpiLocked, 33),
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
    assert_eq!(disc_a, (a + 1) as u16);
    assert_eq!(error.custom_code(), Some(0xB100 + u32::from(disc_a)));
    assert_eq!(
        error.custom_code() == Error::from(kind_b).custom_code(),
        a == b
    );
    let expected = match (offset, disc_a) {
        (Error::NO_OFFSET, 16) => ProgramError::InvalidAccountOwner,
        (Error::NO_OFFSET, 18) => ProgramError::AccountBorrowFailed,
        (Error::NO_OFFSET, 19) => ProgramError::InvalidRealloc,
        (Error::NO_OFFSET, 20) => ProgramError::AccountNotRentExempt,
        (Error::NO_OFFSET, 24) => ProgramError::AccountAlreadyInitialized,
        _ => ProgramError::Custom(0xB100 + u32::from(disc_a)),
    };
    assert_eq!(ProgramError::from(error), expected);
    assert_eq!(Error::from(kind_a), Error::new(kind_a, Error::NO_OFFSET));
    kani::cover!(a == 32, "last v0.7 fault (CpiLocked=33) included");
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
    let native: u64 = kani::any();
    kani::assume((2..=26).contains(&native));
    let code = native << 32;
    let sdk = ProgramError::from(code);
    assert_eq!(Error::from(sdk.clone()), Error::Program { code });
    assert_eq!(ProgramError::from(Error::from(sdk.clone())), sdk);
    assert_eq!(u64::from(ProgramError::from(code)), code);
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
