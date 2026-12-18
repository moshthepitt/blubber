//! Checked raw byte-move, word-write, and admitted read-coordinate primitives.

use crate::arithmetic::{checked_delta, checked_u32};
#[cfg(verus_only)]
use crate::words;
use crate::words::read_u32;
use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

pub use crate::moves::move_bytes;
pub use crate::words::write_u32;

verus! {

/// Envelope identity and minimum length premise.
pub open spec fn account_identity(bytes: Seq<u8>, discriminator: [u8; 8], minimum: u32) -> bool {
    bytes.len() >= 12 && words::le_word(bytes, 8) >= 12 + minimum
        && forall|i: int| 0 <= i < 8 ==> #[trigger] bytes[i] == discriminator[i]
}

/// Exact admission of a typed account envelope, including representable extents.
pub open spec fn account_admitted(bytes: Seq<u8>, discriminator: [u8; 8], minimum: u32) -> bool {
    &&& exists|i: int| 0 <= i < 8 && #[trigger] discriminator[i] != 0
    &&& 12 <= bytes.len() <= u32::MAX
    &&& 12 + minimum <= u32::MAX
    &&& account_identity(bytes, discriminator, minimum)
    &&& words::le_word(bytes, 8) <= bytes.len()
}

/// Checks the account envelope, discriminator, and minimum logical length.
/// Returns the current logical end, excluding physical spare capacity.
#[doc(hidden)]
#[inline(always)]
pub fn account_used(bytes: &[u8], discriminator: [u8; 8], minimum: u32) -> (result: Result<u32>)
    ensures result.is_ok() == account_admitted(bytes@, discriminator, minimum),
        result.is_ok() ==> 12 <= result.unwrap() <= bytes.len() <= u32::MAX
        && words::le_word(bytes@, 8) == result.unwrap()
        && account_identity(bytes@, discriminator, minimum),
{
    if discriminator == [0u8; 8] { return Err(ErrorKind::InvalidSchema.into()); }
    checked_u32(bytes.len())?;
    if bytes.len() < 12 { return Err(Error::new(ErrorKind::Truncated, 0)); }
    let actual_bytes = &bytes[..8];
    let expected_bytes = &discriminator[..];
    let actual = crate::words::header_word64(actual_bytes);
    let expected = crate::words::header_word64(expected_bytes);
    proof {
        if account_admitted(bytes@, discriminator, minimum) {
            assert(actual_bytes@ =~= expected_bytes@);
        }
    }
    if actual != expected {
        return Err(Error::new(ErrorKind::Discriminator, 0));
    }
    proof {
        vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
        assert(vstd::bytes::spec_u64_to_le_bytes(actual) == actual_bytes@);
        assert(vstd::bytes::spec_u64_to_le_bytes(expected) == expected_bytes@);
        assert(actual_bytes@ == discriminator@);
        assert(bytes@.subrange(0, 8) == discriminator@);
    }
    let minimum_used = checked_delta(12, minimum as i64)?;
    let used = crate::words::read_contained_word(bytes, 8);
    if used < minimum_used || used as usize > bytes.len() { return Err(Error::new(ErrorKind::UsedLength, 8)); }
    proof {
        assert forall|i: int| 0 <= i < 8 implies #[trigger] bytes@[i] == discriminator[i] by {}
    }
    Ok(used)
}

/// Returns the next exact borrowed chunk, or permanent exhaustion.
#[doc(hidden)]
#[inline(always)]
pub fn split_fixed_chunk(bytes: &[u8], width: usize) -> (result: Option<(&[u8], &[u8])>)
    requires width > 0, bytes.len() % width == 0,
    ensures result.is_some() == (bytes.len() > 0),
        result.is_some() ==> {
            let (chunk, tail) = result.unwrap();
            &&& chunk.len() == width
            &&& tail.len() == bytes.len() - width
            &&& chunk@ == bytes@.subrange(0, width as int)
            &&& tail@ == bytes@.subrange(width as int, bytes.len() as int)
            &&& chunk@ + tail@ == bytes@
        },
    no_unwind
{
    if bytes.len() < width {
        proof { vstd::arithmetic::div_mod::lemma_small_mod(bytes.len() as nat, width as nat); }
        None
    } else {
        Some(bytes.split_at(width))
    }
}

/// Recovers a chunk's absolute start from its admitted end and remaining bytes.
#[doc(hidden)]
#[inline(always)]
pub fn fixed_chunk_base(end: u32, remaining: usize) -> (result: u32)
    requires remaining <= end,
    ensures result == end - remaining,
    no_unwind
{
    proof { vstd::arithmetic::div_mod::lemma_small_mod((end - remaining) as nat, u32::MAX as nat + 1); }
    end.wrapping_sub(remaining as u32)
}

/// Recovers an immutable region's end without repeating its admitted bound check.
#[doc(hidden)]
#[inline(always)]
pub fn fixed_chunk_end(base: u32, len: usize) -> (result: u32)
    requires base + len <= u32::MAX,
    ensures result == base + len,
    no_unwind
{
    proof { vstd::arithmetic::div_mod::lemma_small_mod((base + len) as nat, u32::MAX as nat + 1); }
    base.wrapping_add(len as u32)
}

/// Exact fixed-list shape, without visiting any element domain.
pub open spec fn read_chunks_admitted(bytes: Seq<u8>, width: u32) -> bool {
    0 < width && 4 <= bytes.len() <= u32::MAX
        && bytes.len() == 4 + words::le_word(bytes, 0) * width
}

/// Checks the count/product/extent once and borrows the complete fixed payload.
#[doc(hidden)]
#[inline(always)]
#[allow(clippy::question_mark)]
pub fn fixed_read_payload(bytes: &[u8], width: u32) -> (result: Result<&[u8]>)
    requires bytes.len() <= u32::MAX,
    ensures result.is_ok() == read_chunks_admitted(bytes@, width),
        result.is_ok() ==> result.unwrap()@ == bytes@.subrange(4, bytes.len() as int),
    no_unwind
{
    if width == 0 { return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET)); }
    let count = match read_u32(bytes, 0) { Ok(count) => count, Err(error) => return Err(error) };
    let payload = match count.checked_mul(width) {
        Some(len) => len,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let end = match payload.checked_add(4) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if end as usize > bytes.len() { return Err(Error::new(ErrorKind::Truncated, 4)); }
    if (end as usize) < bytes.len() { return Err(Error::new(ErrorKind::InvalidBoundary, end)); }
    Ok(bytes.split_at(4).1)
}

/// Computes a directory coordinate inside a previously admitted extent.
#[doc(hidden)]
#[inline(always)]
pub fn indexed_coordinate(base: usize, index: usize, stride: usize) -> (result: usize)
    requires base + index * stride <= u32::MAX,
    ensures result == base + index * stride,
    no_unwind
{
    proof {
        assert(index * stride <= usize::MAX) by(nonlinear_arith)
            requires base + index * stride <= u32::MAX, u32::MAX <= usize::MAX;
        vstd::arithmetic::div_mod::lemma_small_mod((index * stride) as nat, usize::MAX as nat + 1);
        vstd::arithmetic::div_mod::lemma_small_mod((base + index * stride) as nat, usize::MAX as nat + 1);
    }
    base.wrapping_add(index.wrapping_mul(stride))
}

/// Reads one directory word within the admitted, unchanged directory extent.
#[doc(hidden)]
#[inline(always)]
pub fn indexed_read_word(bytes: &[u8], at: usize) -> (value: u32)
    requires at + 4 <= bytes.len(),
    ensures value == words::le_word(bytes@, at as int),
    no_unwind
{
    let (_, rest) = bytes.split_at(at);
    let (word, _) = rest.split_at(4);
    word[0] as u32 + word[1] as u32 * 256 + word[2] as u32 * 65536 + word[3] as u32 * 16777216
}

}
