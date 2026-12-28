//! Checked byte spans and unaligned little-endian words.

use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// A half-open wire region, `[start, end)`.
///
/// Public fields allow descriptor construction. Consumers must check ordering
/// and containment; constructing a `Span` alone establishes no invariant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// First byte of the region.
    pub start: u32,
    /// Exclusive end of the region.
    pub end: u32,
}

/// Exact span acceptance, including empty regions at the parent end.
pub open spec fn span_iff(result: Result<Span>, start: u32, len: u32, limit: u32) -> bool {
    match result {
        Ok(span) => span.start == start && span.end == start as int + len
            && start as int + len <= limit,
        Err(error) => if start as int + len > u32::MAX {
            error == (Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: start })
        } else {
            start as int + len > limit
                && error == (Error::Fault { kind: ErrorKind::InvalidBoundary, offset: start })
        },
    }
}

/// Checks `start + len` for wire overflow, then for containment in `limit`.
///
/// Returns `ArithmeticOverflow` before `InvalidBoundary`; both identify
/// `start`. Equal boundaries and an empty span at `limit` are valid.
pub fn checked_span(start: u32, len: u32, limit: u32) -> (result: Result<Span>)
    ensures span_iff(result, start, len, limit),
{
    match start.checked_add(len) {
        None => Err(Error::new(ErrorKind::ArithmeticOverflow, start)),
        Some(end) => {
            if end > limit {
                Err(Error::new(ErrorKind::InvalidBoundary, start))
            } else {
                Ok(Span { start, end })
            }
        },
    }
}

/// Mathematical little-endian value of four bytes at `at`.
pub open spec fn le_word(bytes: Seq<u8>, at: int) -> int
    recommends 0 <= at, at + 4 <= bytes.len(),
{
    bytes[at] as int + bytes[at + 1] as int * 256
        + bytes[at + 2] as int * 65536 + bytes[at + 3] as int * 16777216
}

/// Restricting a slice preserves each contained directory word.
pub(crate) proof fn word_subrange(bytes:Seq<u8>,start:int,end:int,at:int)
    requires 0<=start<=end<=bytes.len(),0<=at,at+4<=end-start,
    ensures le_word(bytes.subrange(start,end),at)==le_word(bytes,start+at),
{
}

/// A word must fit both the wire address space and the actual slice.
pub open spec fn word_fits(len: int, at: u32) -> bool {
    at as int + 4 <= u32::MAX && at as int + 4 <= len
}

/// The word gateway's ordered fault classification.
pub open spec fn word_error(at: u32) -> Error {
    Error::Fault {
        kind: if at as int + 4 > u32::MAX { ErrorKind::ArithmeticOverflow }
            else { ErrorKind::Truncated },
        offset: at,
    }
}

/// A successful read decodes exactly the mathematical LE value.
pub open spec fn decode_exact(result: Result<u32>, bytes: Seq<u8>, at: u32) -> bool {
    match result {
        Ok(value) => word_fits(bytes.len() as int, at) && value == le_word(bytes, at as int),
        Err(_) => true,
    }
}

/// Rejection occurs exactly outside the word's domain, with the specified fault.
pub open spec fn decode_rejects(result: Result<u32>, bytes: Seq<u8>, at: u32) -> bool {
    match result {
        Ok(_) => word_fits(bytes.len() as int, at),
        Err(error) => !word_fits(bytes.len() as int, at) && error == word_error(at),
    }
}

/// Reads an unaligned four-byte little-endian word.
///
/// An overflowing wire end returns `ArithmeticOverflow`; a short slice returns
/// `Truncated`. Errors identify the start of the word. No alignment is required.
#[inline(always)]
pub fn read_u32(bytes: &[u8], at: u32) -> (result: Result<u32>)
    ensures
        decode_exact(result, bytes@, at),
        decode_rejects(result, bytes@, at),
    no_unwind
{
    let end = match at.checked_add(4) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, at)),
    };
    if end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, at));
    }
    let index = at as usize;
    // Explicit byte arithmetic keeps the endian contract inside the proof.
    Ok(bytes[index] as u32 + bytes[index + 1] as u32 * 256
        + bytes[index + 2] as u32 * 65536 + bytes[index + 3] as u32 * 16777216)
}

/// Reads an exact, prechecked directory word through a bounded four-byte loan.
#[inline(always)]
pub(crate) fn directory_word(bytes: &[u8], at: usize) -> (value: u32)
    requires at + 4 <= bytes.len(),
    ensures value == le_word(bytes@, at as int),
    no_unwind
{
    read_contained_word(bytes, at)
}

/// Writes an exact, prechecked little-endian four-byte word through a bounded four-byte loan.
#[inline(always)]
pub(crate) fn write_directory_word(bytes: &mut [u8], at: usize, value: u32)
    requires at + 4 <= old(bytes).len(),
    ensures
        final(bytes).len() == old(bytes).len(),
        le_word(final(bytes)@, at as int) == value,
        forall|p: int| 0 <= p < old(bytes).len() && !(at <= p < at + 4)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let (_, suffix) = bytes.split_at_mut(at);
    let (word, _) = suffix.split_at_mut(4);
    word[0] = (value & 0xff) as u8;
    word[1] = ((value >> 8) & 0xff) as u8;
    word[2] = ((value >> 16) & 0xff) as u8;
    word[3] = (value >> 24) as u8;
    proof {
        assert(
            ((value & 0xff) as u8) as int
                + (((value >> 8) & 0xff) as u8) as int * 256
                + (((value >> 16) & 0xff) as u8) as int * 65536
                + ((value >> 24) as u8) as int * 16777216
                == value as int
        ) by(bit_vector);
    }
}

/// Decodes an admitted key block with safe byte reads.
#[inline(always)]
pub(crate) fn key_word64(bytes:&[u8])->(value:u64)
    requires bytes.len()==8,
    ensures value==vstd::bytes::spec_u64_from_le_bytes(bytes@),
    no_unwind
{
    let value=(bytes[0] as u64) | ((bytes[1] as u64)<<8) | ((bytes[2] as u64)<<16) | ((bytes[3] as u64)<<24) | ((bytes[4] as u64)<<32) | ((bytes[5] as u64)<<40) | ((bytes[6] as u64)<<48) | ((bytes[7] as u64)<<56);
    proof {
        let a0=bytes@[0];
        let a1=bytes@[1];
        let a2=bytes@[2];
        let a3=bytes@[3];
        let a4=bytes@[4];
        let a5=bytes@[5];
        let a6=bytes@[6];
        let a7=bytes@[7];
        assert((value&0xff) as u8==a0 && ((value>>8)&0xff) as u8==a1 && ((value>>16)&0xff) as u8==a2 && ((value>>24)&0xff) as u8==a3 && ((value>>32)&0xff) as u8==a4 && ((value>>40)&0xff) as u8==a5 && ((value>>48)&0xff) as u8==a6 && ((value>>56)&0xff) as u8==a7) by(bit_vector)
            requires value==((a0 as u64) | ((a1 as u64)<<8) | ((a2 as u64)<<16) | ((a3 as u64)<<24) | ((a4 as u64)<<32) | ((a5 as u64)<<40) | ((a6 as u64)<<48) | ((a7 as u64)<<56));
        vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
        vstd::bytes::spec_u64_to_le_bytes_to_open(value);
        assert(vstd::bytes::spec_u64_to_le_bytes_open(value) =~= bytes@);
        assert(vstd::bytes::spec_u64_to_le_bytes(value)==bytes@);
    }
    value
}

/// Adds prechecked coordinates without repeating an overflow branch.
#[inline(always)]
pub(crate) fn add_bounded(a:usize,b:usize)->(result:usize)
    requires a+b<=usize::MAX,
    ensures result==a+b,
    no_unwind
{
    proof {vstd::arithmetic::div_mod::lemma_small_mod(a as nat+b as nat,usize::MAX as nat+1);}
    a.wrapping_add(b)
}

/// Exact encoded bytes in the destination word.
pub open spec fn encode_exact(bytes: Seq<u8>, at: int, value: u32) -> bool {
    &&& bytes[at] == value as int % 256
    &&& bytes[at + 1] == value as int / 256 % 256
    &&& bytes[at + 2] == value as int / 65536 % 256
    &&& bytes[at + 3] == value as int / 16777216
}

/// Decoding and re-encoding a contained word preserves its four bytes.
#[verifier::spinoff_prover]
#[verifier::rlimit(240)]
pub proof fn word_roundtrip(bytes: Seq<u8>, at: int)
    requires 0 <= at, at + 4 <= bytes.len(),
    ensures encode_exact(bytes, at, le_word(bytes, at) as u32),
{ }

/// Bytes outside the destination word retain their original values.
pub open spec fn encode_frame(before: Seq<u8>, after: Seq<u8>, at: int) -> bool {
    &&& after.len() == before.len()
    &&& forall|i: int| 0 <= i < before.len() && !(at <= i < at + 4)
        ==> after[i] == before[i]
}

/// Every failed write preserves the complete supplied buffer.
pub open spec fn encode_no_write_on_error(
    result: Result<()>, before: Seq<u8>, after: Seq<u8>, at: u32,
) -> bool {
    match result {
        Ok(()) => word_fits(before.len() as int, at),
        Err(error) => !word_fits(before.len() as int, at)
            && error == word_error(at) && after == before,
    }
}

/// Writes an unaligned four-byte little-endian word after checking all bounds.
///
/// Returns the same faults as [`read_u32`]. Every error leaves the entire
/// supplied slice unchanged; success changes only `[at, at + 4)`.
#[inline(always)]
pub fn write_u32(bytes: &mut [u8], at: u32, value: u32) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => word_fits(old(bytes)@.len() as int, at)
                && encode_exact(final(bytes)@, at as int, value)
                && le_word(final(bytes)@, at as int) == value
                && encode_frame(old(bytes)@, final(bytes)@, at as int),
            Err(_) => true,
        },
        encode_no_write_on_error(result, old(bytes)@, final(bytes)@, at),
    no_unwind
{
    let end = match at.checked_add(4) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, at)),
    };
    if end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, at));
    }
    let index = at as usize;
    bytes[index] = (value % 256) as u8;
    bytes[index + 1] = (value / 256 % 256) as u8;
    bytes[index + 2] = (value / 65536 % 256) as u8;
    bytes[index + 3] = (value / 16777216) as u8;
    Ok(())
}

/// Decodes a word whose complete range was admitted by its caller.
#[inline(always)]
pub(crate) fn read_contained_word(bytes: &[u8], at: usize) -> (result: u32)
    requires at as int + 4 <= bytes.len(),
    ensures result == le_word(bytes@, at as int),
    no_unwind
{
    let (_, suffix) = bytes.split_at(at);
    let (word, _) = suffix.split_at(4);
    let b0 = word[0];
    let b1 = word[1];
    let b2 = word[2];
    let b3 = word[3];
    let value = (b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24);
    proof {
        assert(
            ((b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24)) as int
                == b0 as int + b1 as int * 256 + b2 as int * 65536 + b3 as int * 16777216
        ) by(bit_vector);
    }
    value
}

/// Adds two prechecked `u32` coordinates without an overflow panic branch.
#[allow(dead_code)]
#[inline(always)]
pub fn add_bounded_u32(a: u32, b: u32) -> (result: u32)
    requires a as int + b as int <= u32::MAX,
    ensures result as int == a as int + b as int,
    no_unwind
{
    proof {
        vstd::arithmetic::div_mod::lemma_small_mod(
            a as nat + b as nat,
            u32::MAX as nat + 1,
        );
    }
    a.wrapping_add(b)
}

/// Subtracts ordered `u32` coordinates without an underflow panic branch.
#[allow(dead_code)]
#[inline(always)]
pub fn sub_bounded_u32(a: u32, b: u32) -> (result: u32)
    requires b <= a,
    ensures result as int == a as int - b as int,
    no_unwind
{
    proof {
        vstd::arithmetic::div_mod::lemma_small_mod(
            (a - b) as nat,
            u32::MAX as nat + 1,
        );
    }
    a.wrapping_sub(b)
}

/// Multiplies two prechecked `u32` values without an overflow panic branch.
#[allow(dead_code)]
#[inline(always)]
pub fn mul_bounded(a: u32, b: u32) -> (result: u32)
    requires a as int * b as int <= u32::MAX,
    ensures result as int == a as int * b as int,
    no_unwind
{
    proof {
        assert(0 <= a as int * b as int) by(nonlinear_arith)
            requires a >= 0, b >= 0;
        vstd::arithmetic::div_mod::lemma_small_mod(
            (a as int * b as int) as nat,
            u32::MAX as nat + 1,
        );
    }
    a.wrapping_mul(b)
}

/// Mathematical little-endian value of two bytes at `at`.
pub open spec fn le_u16(bytes: Seq<u8>, at: int) -> int
    recommends 0 <= at, at + 2 <= bytes.len(),
{
    bytes[at] as int + bytes[at + 1] as int * 256
}

/// A two-byte word must fit both the wire address space and the actual slice.
pub open spec fn u16_fits(len: int, at: u32) -> bool {
    at as int + 2 <= u32::MAX && at as int + 2 <= len
}

/// The two-byte word gateway's ordered fault classification.
pub open spec fn u16_error(at: u32) -> Error {
    Error::Fault {
        kind: if at as int + 2 > u32::MAX {
            ErrorKind::ArithmeticOverflow
        } else {
            ErrorKind::Truncated
        },
        offset: at,
    }
}

/// Reads an unaligned two-byte little-endian integer.
///
/// An overflowing wire end returns `ArithmeticOverflow`; a short slice returns
/// `Truncated`. Errors identify the start of the word. No alignment is required.
#[allow(dead_code)]
#[inline(always)]
pub fn read_u16(bytes: &[u8], offset: u32) -> (result: Result<u16>)
    ensures
        match result {
            Ok(value) => u16_fits(bytes@.len() as int, offset)
                && value as int == le_u16(bytes@, offset as int),
            Err(error) => !u16_fits(bytes@.len() as int, offset)
                && error == u16_error(offset),
        },
    no_unwind
{
    let end = match offset.checked_add(2) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, offset)),
    };
    if end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, offset));
    }
    let index = offset as usize;
    Ok(bytes[index] as u16 + bytes[index + 1] as u16 * 256)
}

/// Decodes a two-byte little-endian word whose range was prechecked by its caller.
#[inline(always)]
pub(crate) fn read_contained_u16(bytes: &[u8], at: usize) -> (result: u16)
    requires at as int + 2 <= bytes.len(),
    ensures result as int == le_u16(bytes@, at as int),
    no_unwind
{
    let (_, suffix) = bytes.split_at(at);
    let (word, _) = suffix.split_at(2);
    let b0 = word[0];
    let b1 = word[1];
    let value = (b0 as u16) | ((b1 as u16) << 8);
    proof {
        assert(
            ((b0 as u16) | ((b1 as u16) << 8)) as int == b0 as int + b1 as int * 256
        ) by(bit_vector);
    }
    value
}

/// Exact encoded bytes in the destination two-byte little-endian word.
pub open spec fn encode_u16_exact(bytes: Seq<u8>, at: int, value: u16) -> bool {
    &&& bytes[at] == value as int % 256
    &&& bytes[at + 1] == value as int / 256
}

/// Bytes outside the destination two-byte word retain their original values.
pub open spec fn encode_u16_frame(before: Seq<u8>, after: Seq<u8>, at: int) -> bool {
    &&& after.len() == before.len()
    &&& forall|i: int| 0 <= i < before.len() && !(at <= i < at + 2)
        ==> after[i] == before[i]
}

/// Writes an unaligned two-byte little-endian integer after checking all bounds.
///
/// Returns the same faults as [`read_u16`]. Every error leaves the entire
/// supplied slice unchanged; success changes only `[offset, offset + 2)`.
#[inline(always)]
pub fn write_u16(bytes: &mut [u8], offset: u32, value: u16) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => u16_fits(old(bytes)@.len() as int, offset)
                && encode_u16_exact(final(bytes)@, offset as int, value)
                && le_u16(final(bytes)@, offset as int) == value as int
                && encode_u16_frame(old(bytes)@, final(bytes)@, offset as int),
            Err(error) => !u16_fits(old(bytes)@.len() as int, offset)
                && error == u16_error(offset)
                && final(bytes)@ == old(bytes)@,
        },
    no_unwind
{
    let end = match offset.checked_add(2) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, offset)),
    };
    if end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, offset));
    }
    let index = offset as usize;
    bytes[index] = (value % 256) as u8;
    bytes[index + 1] = (value / 256) as u8;
    Ok(())
}

/// Mathematical big-endian `u64` value of eight bytes at `at`.
pub open spec fn be_word64(bytes: Seq<u8>, at: int) -> u64
    recommends 0 <= at, at + 8 <= bytes.len(),
{
    ((bytes[at] as u64) << 56)
        | ((bytes[at + 1] as u64) << 48)
        | ((bytes[at + 2] as u64) << 40)
        | ((bytes[at + 3] as u64) << 32)
        | ((bytes[at + 4] as u64) << 24)
        | ((bytes[at + 5] as u64) << 16)
        | ((bytes[at + 6] as u64) << 8)
        | (bytes[at + 7] as u64)
}

/// Reads an unaligned eight-byte big-endian word from a prechecked slice offset.
#[allow(dead_code)]
#[inline(always)]
pub fn read_be64(bytes: &[u8], offset: usize) -> (result: u64)
    requires offset + 8 <= bytes.len(),
    ensures
        result == be_word64(bytes@, offset as int),
        ((result >> 56) & 0xff) as u8 == bytes@[offset as int],
        ((result >> 48) & 0xff) as u8 == bytes@[offset as int + 1],
        ((result >> 40) & 0xff) as u8 == bytes@[offset as int + 2],
        ((result >> 32) & 0xff) as u8 == bytes@[offset as int + 3],
        ((result >> 24) & 0xff) as u8 == bytes@[offset as int + 4],
        ((result >> 16) & 0xff) as u8 == bytes@[offset as int + 5],
        ((result >> 8) & 0xff) as u8 == bytes@[offset as int + 6],
        (result & 0xff) as u8 == bytes@[offset as int + 7],
    no_unwind
{
    let (_, suffix) = bytes.split_at(offset);
    let (word, _) = suffix.split_at(8);
    let b0 = word[0];
    let b1 = word[1];
    let b2 = word[2];
    let b3 = word[3];
    let b4 = word[4];
    let b5 = word[5];
    let b6 = word[6];
    let b7 = word[7];
    let value = ((b0 as u64) << 56)
        | ((b1 as u64) << 48)
        | ((b2 as u64) << 40)
        | ((b3 as u64) << 32)
        | ((b4 as u64) << 24)
        | ((b5 as u64) << 16)
        | ((b6 as u64) << 8)
        | (b7 as u64);
    proof {
        assert(
            ((value >> 56) & 0xff) as u8 == b0
                && ((value >> 48) & 0xff) as u8 == b1
                && ((value >> 40) & 0xff) as u8 == b2
                && ((value >> 32) & 0xff) as u8 == b3
                && ((value >> 24) & 0xff) as u8 == b4
                && ((value >> 16) & 0xff) as u8 == b5
                && ((value >> 8) & 0xff) as u8 == b6
                && (value & 0xff) as u8 == b7
        ) by(bit_vector)
            requires value == (((b0 as u64) << 56)
                | ((b1 as u64) << 48)
                | ((b2 as u64) << 40)
                | ((b3 as u64) << 32)
                | ((b4 as u64) << 24)
                | ((b5 as u64) << 16)
                | ((b6 as u64) << 8)
                | (b7 as u64));
    }
    value
}

/// Every byte in an inactive padding slice is zero.
#[verifier::opaque]
pub open spec fn zero_bytes_valid(bytes: Seq<u8>) -> bool {
    forall|i: int| 0 <= i < bytes.len() ==> bytes[i] == 0u8
}

/// Checks that every inactive padding byte is zero.
///
/// Returns `InvalidPadding` at the first nonzero byte offset relative to `bytes`.
pub fn check_zero_padding(bytes: &[u8]) -> (result: Result<()>)
    ensures
        bytes@.len() <= u32::MAX ==> result.is_ok() == zero_bytes_valid(bytes@),
        result.is_ok() ==> bytes@.len() <= u32::MAX && zero_bytes_valid(bytes@),
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), bytes@.len()),
        result.is_err() && bytes@.len() <= u32::MAX ==> exists|j: int|
            0 <= j < bytes@.len()
            && bytes@[j] != 0u8
            && (forall|k: int| 0 <= k < j ==> bytes@[k] == 0u8)
            && result == Err(Error::Fault { kind: ErrorKind::InvalidPadding, offset: j as u32 }),
    no_unwind
{
    proof { reveal(zero_bytes_valid); }
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let mut i = 0usize;
    while bytes.len() - i >= 8
        invariant
            i <= bytes.len() <= u32::MAX,
            forall|k: int| 0 <= k < i ==> bytes@[k] == 0u8,
        decreases bytes.len() - i,
    {
        let (_, suffix) = bytes.split_at(i);
        let (chunk, _) = suffix.split_at(8);
        let w = key_word64(chunk);
        if w != 0 {
            break;
        }
        proof {
            vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
            vstd::bytes::spec_u64_to_le_bytes_to_open(w);
            assert(vstd::bytes::spec_u64_to_le_bytes_open(w) == chunk@);
            assert(
                (w & 0xff) as u8 == 0u8 && ((w >> 8) & 0xff) as u8 == 0u8
                && ((w >> 16) & 0xff) as u8 == 0u8 && ((w >> 24) & 0xff) as u8 == 0u8
                && ((w >> 32) & 0xff) as u8 == 0u8 && ((w >> 40) & 0xff) as u8 == 0u8
                && ((w >> 48) & 0xff) as u8 == 0u8 && ((w >> 56) & 0xff) as u8 == 0u8
            ) by(bit_vector) requires w == 0u64;
            assert forall|k: int| i <= k < i + 8 implies bytes@[k] == 0u8 by {
                assert(chunk@[k - i] == bytes@[k]);
            }
        }
        i += 8;
    }
    while i < bytes.len()
        invariant
            i <= bytes.len() <= u32::MAX,
            forall|k: int| 0 <= k < i ==> bytes@[k] == 0u8,
        decreases bytes.len() - i,
    {
        if bytes[i] != 0 {
            proof {
                reveal(zero_bytes_valid);
                assert(bytes@[i as int] != 0u8);
            }
            return Err(Error::new(ErrorKind::InvalidPadding, i as u32));
        }
        i += 1;
    }
    Ok(())
}

/// IEEE 754 binary32 canonical domain: rejects non-canonical NaNs (`0x7fc00000` only).
#[verifier::opaque]
pub open spec fn f32_bytes_valid(bytes: Seq<u8>) -> bool {
    bytes.len() == 4 && (
        !((bytes[3] == 0x7f || bytes[3] == 0xff)
            && bytes[2] >= 0x80
            && (bytes[2] > 0x80 || bytes[1] != 0 || bytes[0] != 0))
        || (bytes[3] == 0x7f && bytes[2] == 0xc0 && bytes[1] == 0 && bytes[0] == 0)
    )
}

/// Checks four little-endian bytes for IEEE 754 binary32 with canonical NaN.
#[inline(always)]
pub fn is_valid_f32_bytes(bytes: &[u8]) -> (result: bool)
    ensures result == f32_bytes_valid(bytes@),
    no_unwind
{
    proof { reveal(f32_bytes_valid); }
    if bytes.len() != 4 {
        return false;
    }
    let w = read_contained_word(bytes, 0);
    let res = (w & 0x7fff_ffffu32) <= 0x7f80_0000u32 || w == 0x7fc0_0000u32;
    proof {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let b3 = bytes[3];
        assert(
            w == ((b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24))
        ) by {
            assert(w as int == b0 as int + b1 as int * 256 + b2 as int * 65536 + b3 as int * 16777216);
            assert(
                ((b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24)) as int
                    == b0 as int + b1 as int * 256 + b2 as int * 65536 + b3 as int * 16777216
            ) by(bit_vector);
        }
        assert(
            (((w & 0x7fff_ffffu32) <= 0x7f80_0000u32) || (w == 0x7fc0_0000u32)) == (
                !((b3 == 0x7fu8 || b3 == 0xffu8)
                    && b2 >= 0x80u8
                    && (b2 > 0x80u8 || b1 != 0u8 || b0 != 0u8))
                || (b3 == 0x7fu8 && b2 == 0xc0u8 && b1 == 0u8 && b0 == 0u8)
            )
        ) by(bit_vector)
            requires w == ((b0 as u32) | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24));
    }
    res
}

/// IEEE 754 binary64 canonical domain: rejects non-canonical NaNs (`0x7ff8000000000000` only).
#[verifier::opaque]
pub open spec fn f64_bytes_valid(bytes: Seq<u8>) -> bool {
    bytes.len() == 8 && (
        !((bytes[7] == 0x7f || bytes[7] == 0xff)
            && bytes[6] >= 0xf0
            && (bytes[6] > 0xf0 || bytes[5] != 0 || bytes[4] != 0
                || bytes[3] != 0 || bytes[2] != 0 || bytes[1] != 0 || bytes[0] != 0))
        || (bytes[7] == 0x7f && bytes[6] == 0xf8 && bytes[5] == 0 && bytes[4] == 0
            && bytes[3] == 0 && bytes[2] == 0 && bytes[1] == 0 && bytes[0] == 0)
    )
}

/// Checks eight little-endian bytes for IEEE 754 binary64 with canonical NaN.
#[inline(always)]
pub fn is_valid_f64_bytes(bytes: &[u8]) -> (result: bool)
    ensures result == f64_bytes_valid(bytes@),
    no_unwind
{
    proof { reveal(f64_bytes_valid); }
    if bytes.len() != 8 {
        return false;
    }
    let w = key_word64(bytes);
    let res = (w & 0x7fff_ffff_ffff_ffffu64) <= 0x7ff0_0000_0000_0000u64
        || w == 0x7ff8_0000_0000_0000u64;
    proof {
        vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
        vstd::bytes::spec_u64_to_le_bytes_to_open(w);
        assert(vstd::bytes::spec_u64_to_le_bytes_open(w) == bytes@);
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let b3 = bytes[3];
        let b4 = bytes[4];
        let b5 = bytes[5];
        let b6 = bytes[6];
        let b7 = bytes[7];
        assert(
            (((w & 0x7fff_ffff_ffff_ffffu64) <= 0x7ff0_0000_0000_0000u64)
                || (w == 0x7ff8_0000_0000_0000u64)) == (
                !((b7 == 0x7fu8 || b7 == 0xffu8)
                    && b6 >= 0xf0u8
                    && (b6 > 0xf0u8 || b5 != 0u8 || b4 != 0u8
                        || b3 != 0u8 || b2 != 0u8 || b1 != 0u8 || b0 != 0u8))
                || (b7 == 0x7fu8 && b6 == 0xf8u8 && b5 == 0u8 && b4 == 0u8
                    && b3 == 0u8 && b2 == 0u8 && b1 == 0u8 && b0 == 0u8)
            )
        ) by(bit_vector)
            requires
                ((w & 0xff) as u8) == b0,
                (((w >> 8) & 0xff) as u8) == b1,
                (((w >> 16) & 0xff) as u8) == b2,
                (((w >> 24) & 0xff) as u8) == b3,
                (((w >> 32) & 0xff) as u8) == b4,
                (((w >> 40) & 0xff) as u8) == b5,
                (((w >> 48) & 0xff) as u8) == b6,
                (((w >> 56) & 0xff) as u8) == b7;
    }
    res
}

}

#[cfg(all(test, not(verus_only)))]
mod word_tests {
    use super::{
        add_bounded_u32, check_zero_padding, mul_bounded, read_be64, read_u16, sub_bounded_u32,
        write_u16, write_u32,
    };
    use crate::{Error, ErrorKind};

    #[test]
    fn bounded_u32_arithmetic_matches_exact_values() {
        assert_eq!(add_bounded_u32(0, 0), 0);
        assert_eq!(add_bounded_u32(123, 456), 579);
        assert_eq!(add_bounded_u32(u32::MAX - 5, 5), u32::MAX);

        assert_eq!(sub_bounded_u32(0, 0), 0);
        assert_eq!(sub_bounded_u32(579, 456), 123);
        assert_eq!(sub_bounded_u32(u32::MAX, u32::MAX), 0);
        assert_eq!(sub_bounded_u32(u32::MAX, 0), u32::MAX);

        assert_eq!(mul_bounded(0, u32::MAX), 0);
        assert_eq!(mul_bounded(65535, 65537), u32::MAX);
        assert_eq!(mul_bounded(32, 2048), 65_536);
    }

    #[test]
    fn read_and_write_u16_enforce_bounds_endianness_and_frame() {
        let mut buf = [0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        assert_eq!(write_u16(&mut buf, 1, 0x1234), Ok(()));
        assert_eq!(buf, [0xaa, 0x34, 0x12, 0xdd, 0xee]);
        assert_eq!(read_u16(&buf, 1), Ok(0x1234));
        assert_eq!(read_u16(&buf, 3), Ok(0xeedd));

        let before = buf;
        assert_eq!(read_u16(&buf, 4), Err(Error::new(ErrorKind::Truncated, 4)));
        assert_eq!(
            write_u16(&mut buf, 4, 0x9999),
            Err(Error::new(ErrorKind::Truncated, 4))
        );
        assert_eq!(buf, before);

        assert_eq!(
            read_u16(&buf, u32::MAX - 1),
            Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX - 1))
        );
        assert_eq!(
            write_u16(&mut buf, u32::MAX, 0),
            Err(Error::new(ErrorKind::ArithmeticOverflow, u32::MAX))
        );
        assert_eq!(buf, before);

        assert_eq!(write_u32(&mut buf, 1, 0x0102_0304), Ok(()));
        assert_eq!(buf, [0xaa, 0x04, 0x03, 0x02, 0x01]);
    }

    #[test]
    fn read_be64_matches_std_big_endian() {
        let bytes = [
            0xfe, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x00,
        ];
        for offset in 0..=bytes.len() - 8 {
            let expected = u64::from_be_bytes(bytes[offset..offset + 8].try_into().unwrap());
            assert_eq!(read_be64(&bytes, offset), expected);
        }
    }

    #[test]
    fn check_zero_padding_reports_first_nonzero_offset() {
        assert_eq!(check_zero_padding(&[]), Ok(()));
        assert_eq!(check_zero_padding(&[0u8; 19]), Ok(()));
        let mut buf = [0u8; 19];
        buf[11] = 7;
        buf[15] = 9;
        assert_eq!(
            check_zero_padding(&buf),
            Err(Error::new(ErrorKind::InvalidPadding, 11))
        );
    }
}
