//! Full-width production arithmetic and bounded `u32`/`i64` helpers.

use blubber_core::{
    add_bounded_u32, checked_add, checked_delta, checked_mul, checked_span, checked_u32,
    mul_bounded, sub_bounded_u32, ErrorKind,
};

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

#[kani::proof]
fn arithmetic_delta() {
    let value: u32 = kani::any();
    let delta: i64 = kani::any();
    let sum = value as i128 + delta as i128;
    let expected = if (0..=u32::MAX as i128).contains(&sum) {
        Ok(sum as u32)
    } else {
        Err(ErrorKind::ArithmeticOverflow.into())
    };
    assert_eq!(checked_delta(value, delta), expected);
    kani::cover!(expected.is_ok() && delta < 0, "valid negative delta");
    kani::cover!(expected.is_ok() && delta > 0, "valid positive delta");
    kani::cover!(expected.is_err(), "overflowing delta");
}

#[kani::proof]
fn arithmetic_span() {
    let start: u32 = kani::any();
    let len: u32 = kani::any();
    let limit: u32 = kani::any();
    let end = start as u64 + len as u64;
    let result = checked_span(start, len, limit);
    if end > u32::MAX as u64 {
        assert_eq!(
            result,
            Err(blubber_core::Error::new(
                ErrorKind::ArithmeticOverflow,
                start
            ))
        );
    } else if end > limit as u64 {
        assert_eq!(
            result,
            Err(blubber_core::Error::new(ErrorKind::InvalidBoundary, start))
        );
    } else {
        assert_eq!(
            result,
            Ok(blubber_core::Span {
                start,
                end: end as u32
            })
        );
    }
    kani::cover!(end > u32::MAX as u64, "span end overflow");
    kani::cover!(
        end <= u32::MAX as u64 && end > limit as u64,
        "span exceeds limit"
    );
    kani::cover!(end <= limit as u64, "valid span");
}

#[kani::proof]
fn arithmetic_add_bounded_u32() {
    let a: u32 = kani::any();
    let b: u32 = kani::any();
    kani::assume((a as u64) + (b as u64) <= u32::MAX as u64);
    assert_eq!(add_bounded_u32(a, b) as u64, a as u64 + b as u64);
    kani::cover!(a > 0 && b > 0 && a + b == u32::MAX, "max bounded u32 sum");
}

#[kani::proof]
fn arithmetic_sub_bounded_u32() {
    let a: u32 = kani::any();
    let b: u32 = kani::any();
    kani::assume(a >= b);
    assert_eq!(sub_bounded_u32(a, b), a - b);
    kani::cover!(a == u32::MAX && b == 1, "upper bounded u32 sub");
    kani::cover!(a == b, "equal bounded u32 sub");
}

#[kani::proof]
fn arithmetic_mul_bounded() {
    let a: u32 = kani::any();
    let b: u32 = kani::any();
    kani::assume((a as u64) * (b as u64) <= u32::MAX as u64);
    assert_eq!(mul_bounded(a, b) as u64, (a as u64) * (b as u64));
    kani::cover!(a > 1 && b > 1, "nontrivial bounded u32 mul");
}
