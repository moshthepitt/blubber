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

/// Exact wire bytes of a fixed-width tagged value with trailing zero padding.
pub open spec fn padded_bytes<S: Source>(tag: u8, source: Option<&S>, width: nat) -> Seq<u8> {
    let active = bytes(tag, source);
    active + Seq::new((width - active.len()) as nat, |_i: int| 0u8)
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

/// Writes the tag byte, encodes the active payload, and zero-fills trailing padding.
///
/// # Panics
/// `destination` must have at least `1 + payload_len` bytes, and `payload_len`
/// must equal the child's measured length when `source` is `Some` (or `0` when `None`).
#[inline(always)]
pub fn encode_padded<S: Source>(
    tag: u8,
    source: Option<&S>,
    payload_len: usize,
    destination: &mut [u8],
)
    requires
        trusted(source),
        1 + payload_len <= old(destination).len(),
        bytes(tag, source).len() == 1 + payload_len,
    ensures
        final(destination)@ == padded_bytes(tag, source, old(destination).len() as nat),
    no_unwind
{
    let active_end = 1 + payload_len;
    let (active, padding) = destination.split_at_mut(active_end);
    encode(tag, source, active);
    let ghost pad_len = padding.len();
    let mut i = 0usize;
    while i < padding.len()
        invariant
            i <= padding.len(),
            padding.len() == pad_len,
            pad_len == old(destination).len() - active_end,
            forall|j: int| 0 <= j < i ==> padding@[j] == 0u8,
        decreases padding.len() - i,
    {
        padding[i] = 0;
        i += 1;
    }
    proof {
        assert(padding@ =~= Seq::new((old(destination).len() - active_end) as nat, |_i: int| 0u8));
        assert(destination@ =~= active@ + padding@);
        assert(destination@ =~= padded_bytes(tag, source, old(destination).len() as nat));
    }
}

}
