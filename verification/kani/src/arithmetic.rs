//! Full-width production arithmetic helpers.

use blubber_core::{checked_add, checked_mul, checked_u32, ErrorKind};

#[kani::proof]
fn arithmetic_add() {
    let a: usize = kani::any();
    let b: usize = kani::any();
    let sum = a as u128 + b as u128;
    let expected = if sum <= usize::MAX as u128 {
        Ok(sum as usize)
    } else {
        Err(ErrorKind::ArithmeticOverflow.into())
    };
    assert_eq!(checked_add(a, b), expected);
    kani::cover!(expected.is_ok(), "non-overflowing add");
    kani::cover!(expected.is_err(), "overflowing add");
}

#[kani::proof]
fn arithmetic_mul() {
    let a: usize = kani::any();
    let b: usize = kani::any();
    let product = a as u128 * b as u128;
    let expected = if product <= usize::MAX as u128 {
        Ok(product as usize)
    } else {
        Err(ErrorKind::ArithmeticOverflow.into())
    };
    assert_eq!(checked_mul(a, b), expected);
    kani::cover!(expected.is_ok(), "non-overflowing mul");
    kani::cover!(expected.is_err(), "overflowing mul");
}

#[kani::proof]
fn arithmetic_u32() {
    let value: usize = kani::any();
    assert_eq!(
        checked_u32(value).ok().map(u128::from),
        (value <= u32::MAX as usize).then_some(value as u128)
    );
    if let Err(error) = checked_u32(value) {
        assert_eq!(error, ErrorKind::ArithmeticOverflow.into());
    }
    kani::cover!(value <= u32::MAX as usize, "in-range u32");
    kani::cover!(value > u32::MAX as usize, "overflowing u32");
}
