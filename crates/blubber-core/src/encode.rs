//! Verified low-level byte copy, zero-fill, and prechecked little-endian word writers.
//!
//! Every function in this module is `no_unwind`, allocation-free, and formally verified
//! by Verus with exact byte-for-byte output and frame specifications.

#[cfg(verus_only)]
use crate::words::{
    encode_exact, encode_frame, encode_u16_exact, encode_u16_frame, le_u16, le_word,
    zero_bytes_valid,
};
use vstd::prelude::*;

verus! {

/// Copies an exact byte slice without callbacks or allocation.
///
/// # Panics
/// The destination length must equal the source length; rejection precedes writes.
#[inline]
pub fn encode_bytes(source: &[u8], destination: &mut [u8])
    requires
        old(destination).len() == source.len(),
    ensures
        final(destination)@ == source@,
    no_unwind
{
    assert!(destination.len() == source.len());
    let mut i = 0;
    while i < source.len()
        invariant
            i <= source.len(),
            destination.len() == source.len(),
            forall|j: int| 0 <= j < i ==> destination@[j] == source@[j],
        decreases source.len() - i,
    {
        destination[i] = source[i];
        i += 1;
    }
    assert(destination@ =~= source@);
}

/// Fills every byte of `destination` with zero without allocation or unwinding.
#[inline]
pub fn write_zeroes(destination: &mut [u8])
    ensures
        final(destination).len() == old(destination).len(),
        zero_bytes_valid(final(destination)@),
        forall|j: int| 0 <= j < final(destination).len() ==> final(destination)@[j] == 0u8,
    no_unwind
{
    let len = destination.len();
    let mut i = 0usize;
    while i < len
        invariant
            i <= len,
            destination.len() == len,
            forall|j: int| 0 <= j < i ==> destination@[j] == 0u8,
        decreases len - i,
    {
        destination[i] = 0;
        i += 1;
    }
    proof {
        reveal(zero_bytes_valid);
    }
}

/// Writes an unaligned two-byte little-endian integer at a prechecked byte offset.
///
/// Leaves every byte outside `[at, at + 2)` unchanged.
///
/// # Panics
/// `at + 2` must not exceed `bytes.len()`.
#[inline(always)]
pub fn write_u16_le(bytes: &mut [u8], at: usize, value: u16)
    requires
        at + 2 <= old(bytes).len(),
    ensures
        final(bytes).len() == old(bytes).len(),
        encode_u16_exact(final(bytes)@, at as int, value),
        le_u16(final(bytes)@, at as int) == value as int,
        encode_u16_frame(old(bytes)@, final(bytes)@, at as int),
    no_unwind
{
    let (_, suffix) = bytes.split_at_mut(at);
    let (word, _) = suffix.split_at_mut(2);
    word[0] = (value & 0xff) as u8;
    word[1] = (value >> 8) as u8;
    proof {
        assert(
            ((value & 0xff) as u8) as int == value as int % 256
                && ((value >> 8) as u8) as int == value as int / 256
                && ((value & 0xff) as u8) as int + ((value >> 8) as u8) as int * 256 == value as int
        ) by(bit_vector);
    }
}

/// Writes an unaligned four-byte little-endian integer at a prechecked byte offset.
///
/// Leaves every byte outside `[at, at + 4)` unchanged.
///
/// # Panics
/// `at + 4` must not exceed `bytes.len()`.
#[inline(always)]
pub fn write_u32_le(bytes: &mut [u8], at: usize, value: u32)
    requires
        at + 4 <= old(bytes).len(),
    ensures
        final(bytes).len() == old(bytes).len(),
        encode_exact(final(bytes)@, at as int, value),
        le_word(final(bytes)@, at as int) == value as int,
        encode_frame(old(bytes)@, final(bytes)@, at as int),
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
            ((value & 0xff) as u8) as int == value as int % 256
                && (((value >> 8) & 0xff) as u8) as int == value as int / 256 % 256
                && (((value >> 16) & 0xff) as u8) as int == value as int / 65536 % 256
                && ((value >> 24) as u8) as int == value as int / 16777216
                && ((value & 0xff) as u8) as int
                    + (((value >> 8) & 0xff) as u8) as int * 256
                    + (((value >> 16) & 0xff) as u8) as int * 65536
                    + ((value >> 24) as u8) as int * 16777216
                    == value as int
        ) by(bit_vector);
    }
}

} // verus!
