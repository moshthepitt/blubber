//! Checked machine sizes and wire-width conversions.

use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Exact representability and error behavior for a mathematical size.
pub open spec fn sizes_exact(result: Result<usize>, value: int) -> bool {
    match result {
        Ok(size) => size == value && 0 <= value <= usize::MAX,
        Err(error) => !(0 <= value <= usize::MAX)
            && error == (Error::Fault {
                kind: ErrorKind::ArithmeticOverflow, offset: u32::MAX,
            }),
    }
}

/// Adds two machine sizes, rejecting overflow without truncation.
#[inline(always)]
pub fn checked_add(left: usize, right: usize) -> (result: Result<usize>)
    ensures sizes_exact(result, left as int + right),
{
    match left.checked_add(right) {
        Some(value) => Ok(value),
        None => Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    }
}

/// Multiplies two machine sizes, rejecting overflow without truncation.
#[inline(always)]
pub fn checked_mul(left: usize, right: usize) -> (result: Result<usize>)
    ensures sizes_exact(result, left as int * right),
{
    match left.checked_mul(right) {
        Some(value) => Ok(value),
        None => Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    }
}

/// Converts a machine size to a wire word, rejecting values above `u32::MAX`.
#[inline(always)]
pub fn checked_u32(value: usize) -> (result: Result<u32>)
    ensures match result {
        Ok(word) => word == value && value <= u32::MAX,
        Err(error) => value > u32::MAX && error == (Error::Fault {
            kind: ErrorKind::ArithmeticOverflow, offset: u32::MAX,
        }),
    },
{
    if value > u32::MAX as usize {
        Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
    } else {
        Ok(value as u32)
    }
}

}
