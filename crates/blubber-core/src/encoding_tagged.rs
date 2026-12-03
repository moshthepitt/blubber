//! Shared tag-byte encoding for Option and schema enums.

use crate::encoding_product::Source;
use crate::{checked_delta, Result};
use vstd::prelude::*;

verus! {

/// Exact wire bytes of a unit or payload variant.
pub open spec fn bytes<S: Source>(tag: u8, source: Option<&S>) -> Seq<u8> {
    match source {
        None => seq![tag],
        Some(value) => seq![tag] + value.bytes(),
    }
}

/// A present child supplies its typed projection and codec contract.
pub open spec fn trusted<S: Source>(source: Option<&S>) -> bool {
    match source { None => true, Some(value) => value.trusted_input() }
}

/// Measures a tag and payload while retaining the original child call and first error.
pub open spec fn measurement<S: Source>(source: Option<&S>) -> Result<u32> {
    match source {
        None => Ok(1),
        Some(value) => match value.measurement() {
            Err(error) => Err(error),
            Ok(size) => if size < u32::MAX { Ok((size + 1) as u32) }
                else { Err(crate::Error::Fault { kind: crate::ErrorKind::ArithmeticOverflow, offset: u32::MAX }) },
        },
    }
}

/// Measures the tag and optional payload, preserving the child's first error.
#[inline(always)]
pub fn measure<S: Source>(source: Option<&S>) -> (result: Result<u32>)
    requires trusted(source),
    ensures result == measurement(source),
        result.is_ok() == (bytes(0, source).len() <= u32::MAX),
        result.is_ok() ==> result.unwrap() == bytes(0, source).len(),
    no_unwind
{
    match source {
        None => Ok(1),
        Some(value) => match value.measure() {
            Ok(size) => checked_delta(size, 1),
            Err(error) => Err(error),
        },
    }
}

/// Stores the tag byte and encodes the child in the exact suffix.
///
/// # Panics
/// The destination must have the measured length, and the child must satisfy
/// its encoding contract.
#[inline(always)]
pub fn encode<S: Source>(tag: u8, source: Option<&S>, destination: &mut [u8])
    requires trusted(source), old(destination).len() == bytes(tag, source).len(),
    ensures final(destination)@ == bytes(tag, source),
    no_unwind
{
    let (prefix, payload) = destination.split_at_mut(1);
    prefix[0] = tag;
    if let Some(value) = source {
        value.encode(payload);
    }
    assert(destination@ =~= bytes(tag, source));
}

}
