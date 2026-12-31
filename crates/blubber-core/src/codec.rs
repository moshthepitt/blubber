//! Verified fixed-width wire codecs, [`WireAddress`], and [`FixedOption`].
//!
//! All codecs operate on `&[u8]` / `&mut [u8]` at explicit `u32` byte offsets
//! so generated Verus methods remain stateless (`no_unwind`, zero `unsafe`,
//! zero `solana-address` dependency, identical public API under `verus_only`
//! and `not(verus_only)`).

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark)]

use crate::error::{Error, ErrorKind, Result};
#[cfg(verus_only)]
use crate::search::{lex_less, same_prefix};
use crate::words::check_zero_padding;
#[cfg(verus_only)]
use crate::words::{f32_bytes_valid, f64_bytes_valid, zero_bytes_valid};
use vstd::prelude::*;

verus! {

/// Canonical IEEE-754 binary32 quiet NaN bit pattern accepted on the wire.
pub const CANONICAL_F32_NAN_BITS: u32 = 0x7fc0_0000;

/// Canonical IEEE-754 binary64 quiet NaN bit pattern accepted on the wire.
pub const CANONICAL_F64_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// 32-byte Solana account address representation usable inside `blubber-core` and Verus proofs.
///
/// Shares the exact Tag-4 `WireDescriptor::Address` wire format and lexicographic key order
/// with `solana_address::Address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WireAddress(pub [u8; 32]);

impl WireAddress {
    /// All-zero 32-byte address.
    pub const ZERO: Self = Self([
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]);

    /// Constructs a [`WireAddress`] from raw bytes.
    #[inline(always)]
    pub const fn new(bytes: [u8; 32]) -> (result: Self)
        ensures result.0 == bytes,
        no_unwind
    {
        Self(bytes)
    }

    /// Returns the underlying 32-byte array by value.
    #[inline(always)]
    pub const fn to_bytes(self) -> (result: [u8; 32])
        ensures result == self.0,
        no_unwind
    {
        self.0
    }

    /// Borrows the underlying 32-byte array.
    #[inline(always)]
    pub const fn as_bytes(&self) -> (result: &[u8; 32])
        ensures result == &self.0,
        no_unwind
    {
        &self.0
    }
}

/// Zero-sized `Copy` placeholder used for variable-length fields inside an account's `Prefix` struct.
#[verifier::allow(autoderive_clone_without_spec)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Var;

/// Fixed-width optional wrapper (`1 + T` wire bytes, zero-padded on `None`).
#[verifier::allow(autoderive_clone_without_spec)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FixedOption<T>(pub Option<T>);

impl<T> FixedOption<T> {
    /// Wraps a present value.
    #[inline(always)]
    pub const fn some(value: T) -> (result: Self)
        ensures result.0 == Some(value),
        no_unwind
    {
        Self(Some(value))
    }

    /// Creates an absent fixed optional.
    #[inline(always)]
    pub const fn none() -> (result: Self)
        ensures result.0 == None::<T>,
        no_unwind
    {
        Self(None)
    }
}

impl<T: Copy> FixedOption<T> {
    /// Unwraps the inner [`Option<T>`].
    #[inline(always)]
    pub const fn into_inner(self) -> (result: Option<T>)
        ensures result == self.0,
        no_unwind
    {
        self.0
    }
}

// ===========================================================================
// Little-endian & big-endian byte specs
// ===========================================================================

/// Little-endian 2-byte unsigned decode.
pub open spec fn spec_u16_le(b: Seq<u8>) -> u16
    recommends b.len() == 2,
{
    (b[0] as u16) | ((b[1] as u16) << 8)
}

/// Little-endian 2-byte unsigned encode.
pub open spec fn spec_u16_to_le(v: u16) -> Seq<u8> {
    seq![(v & 0xff) as u8, ((v >> 8) & 0xff) as u8]
}

/// Little-endian 4-byte unsigned decode.
pub open spec fn spec_u32_le(b: Seq<u8>) -> u32
    recommends b.len() == 4,
{
    (b[0] as u32) | ((b[1] as u32) << 8) | ((b[2] as u32) << 16) | ((b[3] as u32) << 24)
}

/// Little-endian 4-byte unsigned encode.
pub open spec fn spec_u32_to_le(v: u32) -> Seq<u8> {
    seq![
        (v & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        ((v >> 16) & 0xff) as u8,
        ((v >> 24) & 0xff) as u8,
    ]
}

/// Little-endian 8-byte unsigned decode.
pub open spec fn spec_u64_le(b: Seq<u8>) -> u64
    recommends b.len() == 8,
{
    (b[0] as u64)
        | ((b[1] as u64) << 8)
        | ((b[2] as u64) << 16)
        | ((b[3] as u64) << 24)
        | ((b[4] as u64) << 32)
        | ((b[5] as u64) << 40)
        | ((b[6] as u64) << 48)
        | ((b[7] as u64) << 56)
}

/// Little-endian 8-byte unsigned encode.
pub open spec fn spec_u64_to_le(v: u64) -> Seq<u8> {
    seq![
        (v & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        ((v >> 16) & 0xff) as u8,
        ((v >> 24) & 0xff) as u8,
        ((v >> 32) & 0xff) as u8,
        ((v >> 40) & 0xff) as u8,
        ((v >> 48) & 0xff) as u8,
        ((v >> 56) & 0xff) as u8,
    ]
}

/// Little-endian 16-byte unsigned decode.
pub open spec fn spec_u128_le(b: Seq<u8>) -> u128
    recommends b.len() == 16,
{
    (spec_u64_le(b.subrange(0, 8)) as u128) | ((spec_u64_le(b.subrange(8, 16)) as u128) << 64)
}

/// Little-endian 16-byte unsigned encode.
pub open spec fn spec_u128_to_le(v: u128) -> Seq<u8> {
    spec_u64_to_le((v & 0xffff_ffff_ffff_ffffu128) as u64)
        + spec_u64_to_le((v >> 64) as u64)
}

/// Big-endian 2-byte canonical unsigned key encode.
pub open spec fn spec_u16_to_be(v: u16) -> Seq<u8> {
    seq![((v >> 8) & 0xff) as u8, (v & 0xff) as u8]
}

/// Big-endian 4-byte canonical unsigned key encode.
pub open spec fn spec_u32_to_be(v: u32) -> Seq<u8> {
    seq![
        ((v >> 24) & 0xff) as u8,
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
    ]
}

/// Big-endian 8-byte canonical unsigned key encode.
pub open spec fn spec_u64_to_be(v: u64) -> Seq<u8> {
    seq![
        ((v >> 56) & 0xff) as u8,
        ((v >> 48) & 0xff) as u8,
        ((v >> 40) & 0xff) as u8,
        ((v >> 32) & 0xff) as u8,
        ((v >> 24) & 0xff) as u8,
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
    ]
}

/// Big-endian 16-byte canonical unsigned key encode.
pub open spec fn spec_u128_to_be(v: u128) -> Seq<u8> {
    spec_u64_to_be((v >> 64) as u64) + spec_u64_to_be((v & 0xffff_ffff_ffff_ffffu128) as u64)
}

/// Whether `width` bytes at `off` fit both `u32` wire address space and `len`.
pub open spec fn fixed_fits(len: int, off: u32, width: nat) -> bool {
    off as int + width <= u32::MAX && off as int + width <= len
}

/// Exact framing predicate for an in-place fixed write at `[off, off + width)`.
pub open spec fn fixed_write_frame(
    before: Seq<u8>,
    after: Seq<u8>,
    off: int,
    encoded: Seq<u8>,
) -> bool {
    &&& after.len() == before.len()
    &&& 0 <= off
    &&& off + encoded.len() <= before.len()
    &&& after.subrange(off, off + encoded.len()) == encoded
    &&& forall|i: int| 0 <= i < before.len() && !(off <= i < off + encoded.len())
        ==> #[trigger] after[i] == before[i]
}

// ===========================================================================
// Roundtrip proof lemmas
// ===========================================================================

/// `spec_u16_le(spec_u16_to_le(v)) == v`.
pub proof fn lemma_u16_le_roundtrip(v: u16)
    ensures
        spec_u16_to_le(v).len() == 2,
        spec_u16_le(spec_u16_to_le(v)) == v,
{
    assert((((v & 0xff) as u8 as u16) | (((v >> 8) & 0xff) as u8 as u16) << 8) == v) by(bit_vector);
}

/// `spec_u32_le(spec_u32_to_le(v)) == v`.
pub proof fn lemma_u32_le_roundtrip(v: u32)
    ensures
        spec_u32_to_le(v).len() == 4,
        spec_u32_le(spec_u32_to_le(v)) == v,
{
    assert(
        (((v & 0xff) as u8 as u32)
            | ((((v >> 8) & 0xff) as u8 as u32) << 8)
            | ((((v >> 16) & 0xff) as u8 as u32) << 16)
            | ((((v >> 24) & 0xff) as u8 as u32) << 24)) == v
    ) by(bit_vector);
}

/// `spec_u64_le(spec_u64_to_le(v)) == v`.
pub proof fn lemma_u64_le_roundtrip(v: u64)
    ensures
        spec_u64_to_le(v).len() == 8,
        spec_u64_le(spec_u64_to_le(v)) == v,
{
    assert(
        (((v & 0xff) as u8 as u64)
            | ((((v >> 8) & 0xff) as u8 as u64) << 8)
            | ((((v >> 16) & 0xff) as u8 as u64) << 16)
            | ((((v >> 24) & 0xff) as u8 as u64) << 24)
            | ((((v >> 32) & 0xff) as u8 as u64) << 32)
            | ((((v >> 40) & 0xff) as u8 as u64) << 40)
            | ((((v >> 48) & 0xff) as u8 as u64) << 48)
            | ((((v >> 56) & 0xff) as u8 as u64) << 56)) == v
    ) by(bit_vector);
}

/// `spec_u128_le(spec_u128_to_le(v)) == v`.
pub proof fn lemma_u128_le_roundtrip(v: u128)
    ensures
        spec_u128_to_le(v).len() == 16,
        spec_u128_le(spec_u128_to_le(v)) == v,
{
    let lo = (v & 0xffff_ffff_ffff_ffffu128) as u64;
    let hi = (v >> 64) as u64;
    lemma_u64_le_roundtrip(lo);
    lemma_u64_le_roundtrip(hi);
    let enc = spec_u128_to_le(v);
    assert(enc.subrange(0, 8) =~= spec_u64_to_le(lo));
    assert(enc.subrange(8, 16) =~= spec_u64_to_le(hi));
    assert((((v & 0xffff_ffff_ffff_ffffu128) as u64 as u128) | (((v >> 64) as u64 as u128) << 64)) == v) by(bit_vector);
}

// ===========================================================================
// Bounds helper
// ===========================================================================

#[inline(always)]
fn check_fixed_bounds(len: usize, off: u32, width: u32) -> (result: Result<u32>)
    ensures
        match result {
            Ok(end) => fixed_fits(len as int, off, width as nat) && end as int == off as int + width as int,
            Err(e) => !fixed_fits(len as int, off, width as nat)
                && e == (Error::Fault {
                    kind: if off as int + width as int > u32::MAX {
                        ErrorKind::ArithmeticOverflow
                    } else {
                        ErrorKind::Truncated
                    },
                    offset: off,
                }),
        },
    no_unwind
{
    let end = match off.checked_add(width) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, off)),
    };
    if end as usize > len {
        return Err(Error::new(ErrorKind::Truncated, off));
    }
    Ok(end)
}

// ===========================================================================
// Offset-indexed `WireFixed` & `WireKey` traits
// ===========================================================================

/// Verus-verified offset-indexed fixed-width wire codec trait.
///
/// Implemented for all Blubber fixed primitives, [`WireAddress`], [`FixedOption<T>`],
/// and generated `#[blubber::record(fixed, verus)]` / `#[blubber::newtype(verus)]` types.
pub trait WireFixed: Copy + Sized {
    /// Mathematical wire width in bytes (strictly positive).
    spec fn spec_size() -> nat;

    /// Whether `bytes` (of length `spec_size()`) is a valid canonical wire encoding.
    spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool;

    /// Mathematical decode of a valid `spec_size()`-byte sequence.
    spec fn spec_decode(bytes: Seq<u8>) -> Self;

    /// Mathematical canonical wire encoding of `self`.
    spec fn spec_encode(self) -> Seq<u8>;

    /// Runtime wire byte width (`== Self::spec_size()`).
    fn wire_size() -> (size: u32)
        requires
            Self::spec_size() <= u32::MAX,
        ensures
            size as nat == Self::spec_size(),
            size > 0,
        no_unwind;

    /// Decodes `Self` from `bytes[off .. off + Self::wire_size()]`.
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>)
        requires
            Self::spec_size() <= u32::MAX,
        ensures
            match result {
                Ok(v) => fixed_fits(bytes@.len() as int, off, Self::spec_size())
                    && Self::spec_valid_bytes(bytes@.subrange(off as int, off as int + Self::spec_size() as int))
                    && v == Self::spec_decode(bytes@.subrange(off as int, off as int + Self::spec_size() as int)),
                Err(_) => !fixed_fits(bytes@.len() as int, off, Self::spec_size())
                    || !Self::spec_valid_bytes(bytes@.subrange(off as int, off as int + Self::spec_size() as int)),
            },
        no_unwind;

    /// Encodes `self` into `bytes[off .. off + Self::wire_size()]` with zero writes on error.
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>)
        requires
            Self::spec_size() <= u32::MAX,
        ensures
            final(bytes)@.len() == old(bytes)@.len(),
            match result {
                Ok(()) => fixed_fits(old(bytes)@.len() as int, off, Self::spec_size())
                    && Self::spec_encode(self).len() == Self::spec_size()
                    && Self::spec_valid_bytes(Self::spec_encode(self))
                    && Self::spec_decode(Self::spec_encode(self)) == self
                    && fixed_write_frame(old(bytes)@, final(bytes)@, off as int, Self::spec_encode(self)),
                Err(_) => !fixed_fits(old(bytes)@.len() as int, off, Self::spec_size())
                    && final(bytes)@ == old(bytes)@,
            },
        no_unwind;
}

/// Verus-verified canonical order-preserving fixed-width map/set key codec.
pub trait WireKey: WireFixed {
    /// Canonical lexicographic wire key bytes (`len == Self::spec_size()`).
    spec fn spec_encode_key(self) -> Seq<u8>;

    /// Encodes `self` in canonical lexicographic key order into `bytes[off .. off + Self::wire_size()]`.
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>)
        requires
            Self::spec_size() <= u32::MAX,
        ensures
            final(bytes)@.len() == old(bytes)@.len(),
            match result {
                Ok(()) => fixed_fits(old(bytes)@.len() as int, off, Self::spec_size())
                    && Self::spec_encode_key(self).len() == Self::spec_size()
                    && fixed_write_frame(old(bytes)@, final(bytes)@, off as int, Self::spec_encode_key(self)),
                Err(_) => !fixed_fits(old(bytes)@.len() as int, off, Self::spec_size())
                    && final(bytes)@ == old(bytes)@,
            },
        no_unwind;

    /// Decodes a canonical key from `bytes[off .. off + Self::wire_size()]`.
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>)
        requires
            Self::spec_size() <= u32::MAX,
        ensures
            match result {
                Ok(v) => fixed_fits(bytes@.len() as int, off, Self::spec_size())
                    && Self::spec_encode_key(v) == bytes@.subrange(off as int, off as int + Self::spec_size() as int),
                Err(_) => true,
            },
        no_unwind;
}

// ===========================================================================
// Primitive implementations
// ===========================================================================

impl WireFixed for u8 {
    open spec fn spec_size() -> nat { 1 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 1 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { bytes[0] }
    open spec fn spec_encode(self) -> Seq<u8> { seq![self] }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 1 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => Ok(bytes[off as usize]),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => {
                bytes[off as usize] = self;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 1) =~= seq![self]);
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for u8 {
    open spec fn spec_encode_key(self) -> Seq<u8> { seq![self] }
    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        self.encode_at(bytes, off)
    }
    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match Self::decode_at(bytes, off) {
            Ok(v) => {
                proof { assert(seq![v] =~= bytes@.subrange(off as int, off as int + 1)); }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for i8 {
    open spec fn spec_size() -> nat { 1 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 1 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { bytes[0] as i8 }
    open spec fn spec_encode(self) -> Seq<u8> { seq![self as u8] }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 1 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => Ok(bytes[off as usize] as i8),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => {
                bytes[off as usize] = self as u8;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 1) =~= seq![self as u8]);
                    assert(((self as u8) as i8) == self) by(bit_vector);
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for i8 {
    open spec fn spec_encode_key(self) -> Seq<u8> { seq![(self as u8) ^ 0x80u8] }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => {
                bytes[off as usize] = (self as u8) ^ 0x80u8;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 1) =~= Self::spec_encode_key(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => {
                let raw = bytes[off as usize];
                let v = (raw ^ 0x80u8) as i8;
                proof {
                    assert((((raw ^ 0x80u8) as i8 as u8) ^ 0x80u8) == raw) by(bit_vector);
                    assert(Self::spec_encode_key(v) =~= bytes@.subrange(off as int, off as int + 1));
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for bool {
    open spec fn spec_size() -> nat { 1 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 1 && (bytes[0] == 0u8 || bytes[0] == 1u8) }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { bytes[0] != 0u8 }
    open spec fn spec_encode(self) -> Seq<u8> { seq![if self { 1u8 } else { 0u8 }] }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 1 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => match bytes[off as usize] {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(Error::new(ErrorKind::InvalidBool, off)),
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 1) {
            Ok(_) => {
                bytes[off as usize] = if self { 1u8 } else { 0u8 };
                proof {
                    assert(bytes@.subrange(off as int, off as int + 1) =~= Self::spec_encode(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for bool {
    open spec fn spec_encode_key(self) -> Seq<u8> { Self::spec_encode(self) }
    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        self.encode_at(bytes, off)
    }
    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match Self::decode_at(bytes, off) {
            Ok(v) => {
                proof { assert(Self::spec_encode_key(v) =~= bytes@.subrange(off as int, off as int + 1)); }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for u16 {
    open spec fn spec_size() -> nat { 2 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 2 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u16_le(bytes) }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u16_to_le(self) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 2 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 2) {
            Ok(_) => {
                let i = off as usize;
                let v = (bytes[i] as u16) | ((bytes[i + 1] as u16) << 8);
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 2) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = (self & 0xff) as u8;
                bytes[i + 1] = ((self >> 8) & 0xff) as u8;
                proof {
                    lemma_u16_le_roundtrip(self);
                    assert(bytes@.subrange(off as int, off as int + 2) =~= spec_u16_to_le(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for u16 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u16_to_be(self) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 2) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = ((self >> 8) & 0xff) as u8;
                bytes[i + 1] = (self & 0xff) as u8;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 2) =~= spec_u16_to_be(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 2) {
            Ok(_) => {
                let i = off as usize;
                let b0 = bytes[i];
                let b1 = bytes[i + 1];
                let v = ((b0 as u16) << 8) | (b1 as u16);
                proof {
                    assert((((v >> 8) & 0xff) as u8) == b0 && ((v & 0xff) as u8) == b1) by(bit_vector)
                        requires v == (((b0 as u16) << 8) | (b1 as u16));
                    assert(spec_u16_to_be(v) =~= bytes@.subrange(off as int, off as int + 2));
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for i16 {
    open spec fn spec_size() -> nat { 2 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 2 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u16_le(bytes) as i16 }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u16_to_le(self as u16) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 2 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u16::decode_at(bytes, off) {
            Ok(v) => Ok(v as i16),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match (self as u16).encode_at(bytes, off) {
            Ok(()) => {
                proof { assert(((self as u16) as i16) == self) by(bit_vector); }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for i16 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u16_to_be((self as u16) ^ 0x8000u16) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        ((self as u16) ^ 0x8000u16).encode_key_at(bytes, off)
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u16::decode_key_at(bytes, off) {
            Ok(u) => {
                let v = (u ^ 0x8000u16) as i16;
                proof {
                    assert((((u ^ 0x8000u16) as i16 as u16) ^ 0x8000u16) == u) by(bit_vector);
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for u32 {
    open spec fn spec_size() -> nat { 4 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 4 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u32_le(bytes) }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u32_to_le(self) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 4 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 4) {
            Ok(_) => {
                let i = off as usize;
                let v = (bytes[i] as u32)
                    | ((bytes[i + 1] as u32) << 8)
                    | ((bytes[i + 2] as u32) << 16)
                    | ((bytes[i + 3] as u32) << 24);
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 4) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = (self & 0xff) as u8;
                bytes[i + 1] = ((self >> 8) & 0xff) as u8;
                bytes[i + 2] = ((self >> 16) & 0xff) as u8;
                bytes[i + 3] = ((self >> 24) & 0xff) as u8;
                proof {
                    lemma_u32_le_roundtrip(self);
                    assert(bytes@.subrange(off as int, off as int + 4) =~= spec_u32_to_le(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for u32 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u32_to_be(self) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 4) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = ((self >> 24) & 0xff) as u8;
                bytes[i + 1] = ((self >> 16) & 0xff) as u8;
                bytes[i + 2] = ((self >> 8) & 0xff) as u8;
                bytes[i + 3] = (self & 0xff) as u8;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 4) =~= spec_u32_to_be(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 4) {
            Ok(_) => {
                let i = off as usize;
                let b0 = bytes[i];
                let b1 = bytes[i + 1];
                let b2 = bytes[i + 2];
                let b3 = bytes[i + 3];
                let v = ((b0 as u32) << 24) | ((b1 as u32) << 16) | ((b2 as u32) << 8) | (b3 as u32);
                proof {
                    assert(
                        (((v >> 24) & 0xff) as u8) == b0
                            && (((v >> 16) & 0xff) as u8) == b1
                            && (((v >> 8) & 0xff) as u8) == b2
                            && ((v & 0xff) as u8) == b3
                    ) by(bit_vector)
                        requires v == (((b0 as u32) << 24) | ((b1 as u32) << 16) | ((b2 as u32) << 8) | (b3 as u32));
                    assert(spec_u32_to_be(v) =~= bytes@.subrange(off as int, off as int + 4));
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for i32 {
    open spec fn spec_size() -> nat { 4 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 4 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u32_le(bytes) as i32 }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u32_to_le(self as u32) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 4 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u32::decode_at(bytes, off) {
            Ok(v) => Ok(v as i32),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match (self as u32).encode_at(bytes, off) {
            Ok(()) => {
                proof { assert(((self as u32) as i32) == self) by(bit_vector); }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for i32 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u32_to_be((self as u32) ^ 0x8000_0000u32) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        ((self as u32) ^ 0x8000_0000u32).encode_key_at(bytes, off)
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u32::decode_key_at(bytes, off) {
            Ok(u) => {
                let v = (u ^ 0x8000_0000u32) as i32;
                proof {
                    assert((((u ^ 0x8000_0000u32) as i32 as u32) ^ 0x8000_0000u32) == u) by(bit_vector);
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for u64 {
    open spec fn spec_size() -> nat { 8 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 8 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u64_le(bytes) }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u64_to_le(self) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 8 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 8) {
            Ok(_) => {
                let i = off as usize;
                let v = (bytes[i] as u64)
                    | ((bytes[i + 1] as u64) << 8)
                    | ((bytes[i + 2] as u64) << 16)
                    | ((bytes[i + 3] as u64) << 24)
                    | ((bytes[i + 4] as u64) << 32)
                    | ((bytes[i + 5] as u64) << 40)
                    | ((bytes[i + 6] as u64) << 48)
                    | ((bytes[i + 7] as u64) << 56);
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 8) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = (self & 0xff) as u8;
                bytes[i + 1] = ((self >> 8) & 0xff) as u8;
                bytes[i + 2] = ((self >> 16) & 0xff) as u8;
                bytes[i + 3] = ((self >> 24) & 0xff) as u8;
                bytes[i + 4] = ((self >> 32) & 0xff) as u8;
                bytes[i + 5] = ((self >> 40) & 0xff) as u8;
                bytes[i + 6] = ((self >> 48) & 0xff) as u8;
                bytes[i + 7] = ((self >> 56) & 0xff) as u8;
                proof {
                    lemma_u64_le_roundtrip(self);
                    assert(bytes@.subrange(off as int, off as int + 8) =~= spec_u64_to_le(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for u64 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u64_to_be(self) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 8) {
            Ok(_) => {
                let i = off as usize;
                bytes[i] = ((self >> 56) & 0xff) as u8;
                bytes[i + 1] = ((self >> 48) & 0xff) as u8;
                bytes[i + 2] = ((self >> 40) & 0xff) as u8;
                bytes[i + 3] = ((self >> 32) & 0xff) as u8;
                bytes[i + 4] = ((self >> 24) & 0xff) as u8;
                bytes[i + 5] = ((self >> 16) & 0xff) as u8;
                bytes[i + 6] = ((self >> 8) & 0xff) as u8;
                bytes[i + 7] = (self & 0xff) as u8;
                proof {
                    assert(bytes@.subrange(off as int, off as int + 8) =~= spec_u64_to_be(self));
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 8) {
            Ok(_) => {
                let i = off as usize;
                let b0 = bytes[i];
                let b1 = bytes[i + 1];
                let b2 = bytes[i + 2];
                let b3 = bytes[i + 3];
                let b4 = bytes[i + 4];
                let b5 = bytes[i + 5];
                let b6 = bytes[i + 6];
                let b7 = bytes[i + 7];
                let v = ((b0 as u64) << 56)
                    | ((b1 as u64) << 48)
                    | ((b2 as u64) << 40)
                    | ((b3 as u64) << 32)
                    | ((b4 as u64) << 24)
                    | ((b5 as u64) << 16)
                    | ((b6 as u64) << 8)
                    | (b7 as u64);
                proof {
                    assert(
                        (((v >> 56) & 0xff) as u8) == b0
                            && (((v >> 48) & 0xff) as u8) == b1
                            && (((v >> 40) & 0xff) as u8) == b2
                            && (((v >> 32) & 0xff) as u8) == b3
                            && (((v >> 24) & 0xff) as u8) == b4
                            && (((v >> 16) & 0xff) as u8) == b5
                            && (((v >> 8) & 0xff) as u8) == b6
                            && ((v & 0xff) as u8) == b7
                    ) by(bit_vector)
                        requires v == (((b0 as u64) << 56) | ((b1 as u64) << 48) | ((b2 as u64) << 40) | ((b3 as u64) << 32) | ((b4 as u64) << 24) | ((b5 as u64) << 16) | ((b6 as u64) << 8) | (b7 as u64));
                    assert(spec_u64_to_be(v) =~= bytes@.subrange(off as int, off as int + 8));
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for i64 {
    open spec fn spec_size() -> nat { 8 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 8 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u64_le(bytes) as i64 }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u64_to_le(self as u64) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 8 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u64::decode_at(bytes, off) {
            Ok(v) => Ok(v as i64),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match (self as u64).encode_at(bytes, off) {
            Ok(()) => {
                proof { assert(((self as u64) as i64) == self) by(bit_vector); }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for i64 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u64_to_be((self as u64) ^ 0x8000_0000_0000_0000u64) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        ((self as u64) ^ 0x8000_0000_0000_0000u64).encode_key_at(bytes, off)
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u64::decode_key_at(bytes, off) {
            Ok(u) => {
                let v = (u ^ 0x8000_0000_0000_0000u64) as i64;
                proof {
                    assert((((u ^ 0x8000_0000_0000_0000u64) as i64 as u64) ^ 0x8000_0000_0000_0000u64) == u) by(bit_vector);
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for u128 {
    open spec fn spec_size() -> nat { 16 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 16 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u128_le(bytes) }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u128_to_le(self) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 16 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 16) {
            Ok(_) => {
                let lo = match u64::decode_at(bytes, off) {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                };
                let hi = match u64::decode_at(bytes, off + 8) {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                };
                proof {
                    let s = bytes@.subrange(off as int, off as int + 16);
                    assert(s.subrange(0, 8) =~= bytes@.subrange(off as int, off as int + 8));
                    assert(s.subrange(8, 16) =~= bytes@.subrange(off as int + 8, off as int + 16));
                }
                Ok((lo as u128) | ((hi as u128) << 64))
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 16) {
            Ok(_) => {
                let lo = (self & 0xffff_ffff_ffff_ffffu128) as u64;
                let hi = (self >> 64) as u64;
                let ghost before = bytes@;
                match lo.encode_at(bytes, off) {
                    Ok(()) => {},
                    Err(e) => return Err(e),
                }
                match hi.encode_at(bytes, off + 8) {
                    Ok(()) => {},
                    Err(e) => return Err(e),
                }
                proof {
                    lemma_u128_le_roundtrip(self);
                    assert(bytes@.subrange(off as int, off as int + 16) =~= spec_u128_to_le(self));
                    assert forall|k: int| 0 <= k < before.len() && !(off as int <= k < off as int + 16)
                        implies #[trigger] bytes@[k] == before[k] by {}
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for u128 {
    open spec fn spec_encode_key(self) -> Seq<u8> { spec_u128_to_be(self) }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 16) {
            Ok(_) => {
                let hi = (self >> 64) as u64;
                let lo = (self & 0xffff_ffff_ffff_ffffu128) as u64;
                let ghost before = bytes@;
                match hi.encode_key_at(bytes, off) {
                    Ok(()) => {},
                    Err(e) => return Err(e),
                }
                match lo.encode_key_at(bytes, off + 8) {
                    Ok(()) => {},
                    Err(e) => return Err(e),
                }
                proof {
                    assert(bytes@.subrange(off as int, off as int + 16) =~= spec_u128_to_be(self));
                    assert forall|k: int| 0 <= k < before.len() && !(off as int <= k < off as int + 16)
                        implies #[trigger] bytes@[k] == before[k] by {}
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 16) {
            Ok(_) => {
                let hi = match u64::decode_key_at(bytes, off) {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                };
                let lo = match u64::decode_key_at(bytes, off + 8) {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                };
                let v = ((hi as u128) << 64) | (lo as u128);
                proof {
                    assert(((v >> 64) as u64) == hi && ((v & 0xffff_ffff_ffff_ffffu128) as u64) == lo) by(bit_vector)
                        requires v == (((hi as u128) << 64) | (lo as u128));
                    assert(spec_u128_to_be(v) =~= bytes@.subrange(off as int, off as int + 16));
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for i128 {
    open spec fn spec_size() -> nat { 16 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 16 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self { spec_u128_le(bytes) as i128 }
    open spec fn spec_encode(self) -> Seq<u8> { spec_u128_to_le(self as u128) }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 16 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u128::decode_at(bytes, off) {
            Ok(v) => Ok(v as i128),
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match (self as u128).encode_at(bytes, off) {
            Ok(()) => {
                proof { assert(((self as u128) as i128) == self) by(bit_vector); }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for i128 {
    open spec fn spec_encode_key(self) -> Seq<u8> {
        spec_u128_to_be((self as u128) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128)
    }

    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        ((self as u128) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128).encode_key_at(bytes, off)
    }

    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match u128::decode_key_at(bytes, off) {
            Ok(u) => {
                let v = (u ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128) as i128;
                proof {
                    assert(
                        (((u ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128) as i128 as u128)
                            ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128) == u
                    ) by(bit_vector);
                }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl WireFixed for WireAddress {
    open spec fn spec_size() -> nat { 32 }
    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool { bytes.len() == 32 }
    open spec fn spec_decode(bytes: Seq<u8>) -> Self {
        WireAddress([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
            bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23],
            bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31],
        ])
    }
    open spec fn spec_encode(self) -> Seq<u8> { self.0@ }

    #[inline(always)]
    fn wire_size() -> (size: u32) { 32 }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match check_fixed_bounds(bytes.len(), off, 32) {
            Ok(_) => {
                let i = off as usize;
                let arr: [u8; 32] = [
                    bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3],
                    bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7],
                    bytes[i + 8], bytes[i + 9], bytes[i + 10], bytes[i + 11],
                    bytes[i + 12], bytes[i + 13], bytes[i + 14], bytes[i + 15],
                    bytes[i + 16], bytes[i + 17], bytes[i + 18], bytes[i + 19],
                    bytes[i + 20], bytes[i + 21], bytes[i + 22], bytes[i + 23],
                    bytes[i + 24], bytes[i + 25], bytes[i + 26], bytes[i + 27],
                    bytes[i + 28], bytes[i + 29], bytes[i + 30], bytes[i + 31],
                ];
                Ok(WireAddress(arr))
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        match check_fixed_bounds(bytes.len(), off, 32) {
            Ok(_) => {
                let i = off as usize;
                let mut k: usize = 0;
                while k < 32
                    invariant
                        0 <= k <= 32,
                        i + 32 <= bytes.len(),
                        bytes@.len() == old(bytes)@.len(),
                        forall|j: int| 0 <= j < k ==> #[trigger] self.0@[j] == bytes@[i as int + j],
                        forall|p: int| 0 <= p < bytes@.len() && !(i as int <= p < i as int + k)
                            ==> #[trigger] bytes@[p] == old(bytes)@[p],
                    decreases 32 - k,
                {
                    bytes[i + k] = self.0[k];
                    k += 1;
                }
                proof {
                    assert(bytes@.subrange(off as int, off as int + 32) =~= self.0@);
                    let decoded = Self::spec_decode(self.0@);
                    assert(decoded.0@ =~= self.0@);
                    assert(decoded.0 =~= self.0);
                    assert(decoded == self);
                }
                Ok(())
            },
            Err(e) => Err(e),
        }
    }
}

impl WireKey for WireAddress {
    open spec fn spec_encode_key(self) -> Seq<u8> { self.0@ }
    #[inline(always)]
    fn encode_key_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        self.encode_at(bytes, off)
    }
    #[inline(always)]
    fn decode_key_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        match Self::decode_at(bytes, off) {
            Ok(v) => {
                proof { assert(v.0@ =~= bytes@.subrange(off as int, off as int + 32)); }
                Ok(v)
            },
            Err(e) => Err(e),
        }
    }
}

impl<T: WireFixed> WireFixed for FixedOption<T> {
    open spec fn spec_size() -> nat { 1 + T::spec_size() }

    open spec fn spec_valid_bytes(bytes: Seq<u8>) -> bool {
        bytes.len() == 1 + T::spec_size() && (
            (bytes[0] == 0u8 && zero_bytes_valid(bytes.subrange(1, bytes.len() as int)))
            || (bytes[0] == 1u8 && T::spec_valid_bytes(bytes.subrange(1, bytes.len() as int)))
        )
    }

    open spec fn spec_decode(bytes: Seq<u8>) -> Self {
        if bytes[0] == 0u8 {
            FixedOption(None)
        } else {
            FixedOption(Some(T::spec_decode(bytes.subrange(1, bytes.len() as int))))
        }
    }

    open spec fn spec_encode(self) -> Seq<u8> {
        match self.0 {
            None => seq![0u8] + Seq::new(T::spec_size(), |_i: int| 0u8),
            Some(v) => seq![1u8] + T::spec_encode(v),
        }
    }

    #[inline(always)]
    fn wire_size() -> (size: u32) {
        T::wire_size() + 1
    }

    #[inline(always)]
    fn decode_at(bytes: &[u8], off: u32) -> (result: Result<Self>) {
        let inner = T::wire_size();
        let total = match inner.checked_add(1) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, off)),
        };
        match check_fixed_bounds(bytes.len(), off, total) {
            Ok(_end) => {
                let tag = bytes[off as usize];
                let payload_off = off + 1;
                if tag == 0 {
                    let (_, tail) = bytes.split_at(payload_off as usize);
                    let (pad, _) = tail.split_at(inner as usize);
                    match check_zero_padding(pad) {
                        Ok(()) => {
                            proof {
                                let sub = bytes@.subrange(off as int, _end as int);
                                assert(sub.subrange(1, sub.len() as int) =~= pad@);
                            }
                            Ok(FixedOption(None))
                        },
                        Err(e) => {
                            proof {
                                let sub = bytes@.subrange(off as int, _end as int);
                                assert(sub.subrange(1, sub.len() as int) =~= pad@);
                            }
                            Err(e.rebase(payload_off))
                        },
                    }
                } else if tag == 1 {
                    match T::decode_at(bytes, payload_off) {
                        Ok(v) => {
                            proof {
                                let sub = bytes@.subrange(off as int, _end as int);
                                assert(sub.subrange(1, sub.len() as int) =~= bytes@.subrange(payload_off as int, _end as int));
                            }
                            Ok(FixedOption(Some(v)))
                        },
                        Err(e) => {
                            proof {
                                let sub = bytes@.subrange(off as int, _end as int);
                                assert(sub.subrange(1, sub.len() as int) =~= bytes@.subrange(payload_off as int, _end as int));
                            }
                            Err(e)
                        },
                    }
                } else {
                    Err(Error::new(ErrorKind::InvalidTag, off))
                }
            },
            Err(e) => Err(e),
        }
    }

    #[inline(always)]
    fn encode_at(self, bytes: &mut [u8], off: u32) -> (result: Result<()>) {
        let inner = T::wire_size();
        let total = match inner.checked_add(1) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, off)),
        };
        match check_fixed_bounds(bytes.len(), off, total) {
            Ok(_end) => {
                let ghost before = bytes@;
                match self.0 {
                    None => {
                        bytes[off as usize] = 0;
                        let mut k: usize = 0;
                        let p = (off + 1) as usize;
                        let n = inner as usize;
                        while k < n
                            invariant
                                0 <= k <= n,
                                p + n == _end as usize <= bytes.len(),
                                bytes@.len() == before.len(),
                                bytes@[off as int] == 0u8,
                                forall|j: int| p as int <= j < p as int + k ==> #[trigger] bytes@[j] == 0u8,
                                forall|q: int| 0 <= q < bytes@.len()
                                    && q != off as int
                                    && !(p as int <= q < p as int + k)
                                    ==> #[trigger] bytes@[q] == before[q],
                            decreases n - k,
                        {
                            bytes[p + k] = 0;
                            k += 1;
                        }
                        proof {
                            reveal(zero_bytes_valid);
                            let enc = Self::spec_encode(self);
                            assert(enc =~= bytes@.subrange(off as int, _end as int));
                            assert(enc.subrange(1, enc.len() as int) =~= Seq::new(T::spec_size(), |_i: int| 0u8));
                            assert(zero_bytes_valid(enc.subrange(1, enc.len() as int)));
                        }
                        Ok(())
                    },
                    Some(v) => {
                        match v.encode_at(bytes, off + 1) {
                            Ok(()) => {},
                            Err(e) => return Err(e),
                        }
                        bytes[off as usize] = 1;
                        proof {
                            let enc = Self::spec_encode(self);
                            assert(enc =~= bytes@.subrange(off as int, _end as int));
                            assert(enc.subrange(1, enc.len() as int) =~= T::spec_encode(v));
                            assert(Self::spec_decode(enc) == self);
                        }
                        Ok(())
                    },
                }
            },
            Err(e) => Err(e),
        }
    }
}

/// Order-preservation proofs for all canonical [`WireKey`] encodings (`a < b <==> lex_less(encode_key(a), encode_key(b))`).
pub proof fn lemma_wire_key_order_u8(a: u8, b: u8)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    if a < b {
        assert(same_prefix(ka, kb, 0) && ka[0] < kb[0]);
    }
}

/// Order-preservation proof for [`i8`] canonical wire keys (`a ^ 0x80`).
pub proof fn lemma_wire_key_order_i8(a: i8, b: i8)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ua = (a as u8) ^ 0x80u8;
    let ub = (b as u8) ^ 0x80u8;
    assert((a < b) == (ua < ub)) by(bit_vector) requires ua == ((a as u8) ^ 0x80u8), ub == ((b as u8) ^ 0x80u8);
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    if a < b {
        assert(same_prefix(ka, kb, 0) && ka[0] < kb[0]);
    }
}

/// Order-preservation proof for [`bool`] canonical wire keys.
pub proof fn lemma_wire_key_order_bool(a: bool, b: bool)
    ensures ((!a && b)) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    if !a && b {
        assert(same_prefix(ka, kb, 0) && ka[0] < kb[0]);
    }
}

/// Order-preservation proof for [`u16`] big-endian wire keys.
pub proof fn lemma_wire_key_order_u16(a: u16, b: u16)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let a0 = ((a >> 8) & 0xff) as u8;
    let a1 = (a & 0xff) as u8;
    let b0 = ((b >> 8) & 0xff) as u8;
    let b1 = (b & 0xff) as u8;
    assert((a < b) == (a0 < b0 || (a0 == b0 && a1 < b1))) by(bit_vector)
        requires a0 == ((a >> 8) & 0xff) as u8, a1 == (a & 0xff) as u8,
                 b0 == ((b >> 8) & 0xff) as u8, b1 == (b & 0xff) as u8;
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    if a < b {
        if a0 < b0 { assert(same_prefix(ka, kb, 0) && ka[0] < kb[0]); }
        else { assert(same_prefix(ka, kb, 1) && ka[1] < kb[1]); }
    }
}

/// Order-preservation proof for [`i16`] signed big-endian wire keys (`^ 0x8000`).
pub proof fn lemma_wire_key_order_i16(a: i16, b: i16)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ua = (a as u16) ^ 0x8000u16;
    let ub = (b as u16) ^ 0x8000u16;
    assert((a < b) == (ua < ub)) by(bit_vector) requires ua == ((a as u16) ^ 0x8000u16), ub == ((b as u16) ^ 0x8000u16);
    lemma_wire_key_order_u16(ua, ub);
}

/// Order-preservation proof for [`u32`] big-endian wire keys.
pub proof fn lemma_wire_key_order_u32(a: u32, b: u32)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    let a0 = ((a >> 24) & 0xff) as u8; let a1 = ((a >> 16) & 0xff) as u8;
    let a2 = ((a >> 8) & 0xff) as u8;  let a3 = (a & 0xff) as u8;
    let b0 = ((b >> 24) & 0xff) as u8; let b1 = ((b >> 16) & 0xff) as u8;
    let b2 = ((b >> 8) & 0xff) as u8;  let b3 = (b & 0xff) as u8;
    assert((a < b) == (a0 < b0 || (a0 == b0 && (a1 < b1 || (a1 == b1 && (a2 < b2 || (a2 == b2 && a3 < b3))))))) by(bit_vector)
        requires a0 == ((a >> 24) & 0xff) as u8, a1 == ((a >> 16) & 0xff) as u8, a2 == ((a >> 8) & 0xff) as u8, a3 == (a & 0xff) as u8,
                 b0 == ((b >> 24) & 0xff) as u8, b1 == ((b >> 16) & 0xff) as u8, b2 == ((b >> 8) & 0xff) as u8, b3 == (b & 0xff) as u8;
    if a < b {
        if a0 < b0 { assert(same_prefix(ka, kb, 0) && ka[0] < kb[0]); }
        else if a1 < b1 { assert(same_prefix(ka, kb, 1) && ka[1] < kb[1]); }
        else if a2 < b2 { assert(same_prefix(ka, kb, 2) && ka[2] < kb[2]); }
        else { assert(same_prefix(ka, kb, 3) && ka[3] < kb[3]); }
    }
}

/// Order-preservation proof for [`i32`] signed big-endian wire keys (`^ 0x8000_0000`).
pub proof fn lemma_wire_key_order_i32(a: i32, b: i32)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ua = (a as u32) ^ 0x8000_0000u32;
    let ub = (b as u32) ^ 0x8000_0000u32;
    assert((a < b) == (ua < ub)) by(bit_vector) requires ua == ((a as u32) ^ 0x8000_0000u32), ub == ((b as u32) ^ 0x8000_0000u32);
    lemma_wire_key_order_u32(ua, ub);
}

/// Order-preservation proof for [`u64`] big-endian wire keys.
pub proof fn lemma_wire_key_order_u64(a: u64, b: u64)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ah = (a >> 32) as u32; let al = (a & 0xffff_ffffu64) as u32;
    let bh = (b >> 32) as u32; let bl = (b & 0xffff_ffffu64) as u32;
    assert((a < b) == (ah < bh || (ah == bh && al < bl))) by(bit_vector)
        requires ah == (a >> 32) as u32, al == (a & 0xffff_ffffu64) as u32,
                 bh == (b >> 32) as u32, bl == (b & 0xffff_ffffu64) as u32;
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    let kah = ah.spec_encode_key(); let kal = al.spec_encode_key();
    let kbh = bh.spec_encode_key(); let kbl = bl.spec_encode_key();
    assert(ka =~= kah + kal) by {
        assert((((a >> 56) & 0xff) as u8) == (((ah >> 24) & 0xff) as u8)
            && (((a >> 48) & 0xff) as u8) == (((ah >> 16) & 0xff) as u8)
            && (((a >> 40) & 0xff) as u8) == (((ah >> 8) & 0xff) as u8)
            && (((a >> 32) & 0xff) as u8) == ((ah & 0xff) as u8)
            && (((a >> 24) & 0xff) as u8) == (((al >> 24) & 0xff) as u8)
            && (((a >> 16) & 0xff) as u8) == (((al >> 16) & 0xff) as u8)
            && (((a >> 8) & 0xff) as u8) == (((al >> 8) & 0xff) as u8)
            && ((a & 0xff) as u8) == ((al & 0xff) as u8)) by(bit_vector)
            requires ah == (a >> 32) as u32, al == (a & 0xffff_ffffu64) as u32;
    };
    assert(kb =~= kbh + kbl) by {
        assert((((b >> 56) & 0xff) as u8) == (((bh >> 24) & 0xff) as u8)
            && (((b >> 48) & 0xff) as u8) == (((bh >> 16) & 0xff) as u8)
            && (((b >> 40) & 0xff) as u8) == (((bh >> 8) & 0xff) as u8)
            && (((b >> 32) & 0xff) as u8) == ((bh & 0xff) as u8)
            && (((b >> 24) & 0xff) as u8) == (((bl >> 24) & 0xff) as u8)
            && (((b >> 16) & 0xff) as u8) == (((bl >> 16) & 0xff) as u8)
            && (((b >> 8) & 0xff) as u8) == (((bl >> 8) & 0xff) as u8)
            && ((b & 0xff) as u8) == ((bl & 0xff) as u8)) by(bit_vector)
            requires bh == (b >> 32) as u32, bl == (b & 0xffff_ffffu64) as u32;
    };
    lemma_wire_key_order_u32(ah, bh);
    lemma_wire_key_order_u32(al, bl);
    if a < b {
        if ah < bh {
            let i = choose|i: int| 0 <= i < 4 && same_prefix(kah, kbh, i) && kah[i] < kbh[i];
            assert(same_prefix(ka, kb, i) && ka[i] < kb[i]);
        } else {
            let i = choose|i: int| 0 <= i < 4 && same_prefix(kal, kbl, i) && kal[i] < kbl[i];
            assert(same_prefix(ka, kb, 4 + i) && ka[4 + i] < kb[4 + i]);
        }
    } else if lex_less(ka, kb) {
        let i = choose|i: int| 0 <= i < 8 && same_prefix(ka, kb, i) && ka[i] < kb[i];
        if i < 4 {
            assert(same_prefix(kah, kbh, i) && kah[i] < kbh[i]);
        } else {
            assert(kah =~= kbh);
            assert(ah == bh) by {
                lemma_wire_key_order_u32(bh, ah);
            };
            assert(same_prefix(kal, kbl, i - 4) && kal[i - 4] < kbl[i - 4]);
        }
    }
}

/// Order-preservation proof for [`i64`] signed big-endian wire keys (`^ (1u64 << 63)`).
pub proof fn lemma_wire_key_order_i64(a: i64, b: i64)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ua = (a as u64) ^ 0x8000_0000_0000_0000u64;
    let ub = (b as u64) ^ 0x8000_0000_0000_0000u64;
    assert((a < b) == (ua < ub)) by(bit_vector)
        requires ua == ((a as u64) ^ 0x8000_0000_0000_0000u64), ub == ((b as u64) ^ 0x8000_0000_0000_0000u64);
    lemma_wire_key_order_u64(ua, ub);
}

/// Order-preservation proof for [`u128`] big-endian wire keys.
pub proof fn lemma_wire_key_order_u128(a: u128, b: u128)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ah = #[verifier::truncate] ((a >> 64) as u64);
    let al = #[verifier::truncate] ((a & 0xffff_ffff_ffff_ffffu128) as u64);
    let bh = #[verifier::truncate] ((b >> 64) as u64);
    let bl = #[verifier::truncate] ((b & 0xffff_ffff_ffff_ffffu128) as u64);
    assert((a < b) == (ah < bh || (ah == bh && al < bl))) by(bit_vector)
        requires ah == ((a >> 64) as u64), al == ((a & 0xffff_ffff_ffff_ffffu128) as u64),
                 bh == ((b >> 64) as u64), bl == ((b & 0xffff_ffff_ffff_ffffu128) as u64);
    let ka = a.spec_encode_key();
    let kb = b.spec_encode_key();
    let kah = ah.spec_encode_key(); let kal = al.spec_encode_key();
    let kbh = bh.spec_encode_key(); let kbl = bl.spec_encode_key();
    assert(ka.len() == 16 && kb.len() == 16 && kah.len() == 8 && kal.len() == 8 && kbh.len() == 8 && kbl.len() == 8);
    assert(ka =~= kah + kal);
    assert(kb =~= kbh + kbl);
    lemma_wire_key_order_u64(ah, bh);
    lemma_wire_key_order_u64(al, bl);
    if a < b {
        if ah < bh {
            let i = choose|i: int| 0 <= i < 8 && same_prefix(kah, kbh, i) && kah[i] < kbh[i];
            assert(same_prefix(ka, kb, i) && ka[i] < kb[i]);
        } else {
            let i = choose|i: int| 0 <= i < 8 && same_prefix(kal, kbl, i) && kal[i] < kbl[i];
            assert(same_prefix(ka, kb, 8 + i) && ka[8 + i] < kb[8 + i]);
        }
    } else if lex_less(ka, kb) {
        let i = choose|i: int| 0 <= i < 16 && same_prefix(ka, kb, i) && ka[i] < kb[i];
        if i < 8 {
            assert(same_prefix(kah, kbh, i)) by {
                assert forall|j: int| 0 <= j < i implies kah[j] == kbh[j] by {
                    assert(ka[j] == kb[j]);
                };
            };
            assert(kah[i] < kbh[i]);
        } else {
            assert(kah =~= kbh) by {
                assert forall|j: int| 0 <= j < 8 implies kah[j] == kbh[j] by {
                    assert(ka[j] == kb[j]);
                };
            };
            assert(ah == bh) by {
                lemma_wire_key_order_u64(bh, ah);
            };
            assert(same_prefix(kal, kbl, i - 8)) by {
                assert forall|j: int| 0 <= j < i - 8 implies kal[j] == kbl[j] by {
                    assert(ka[8 + j] == kb[8 + j]);
                };
            };
            assert(kal[i - 8] < kbl[i - 8]);
        }
    }
}

/// Order-preservation proof for [`i128`] signed big-endian wire keys (`^ 0x8000_0000_0000_0000_0000_0000_0000_0000`).
pub proof fn lemma_wire_key_order_i128(a: i128, b: i128)
    ensures (a < b) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
    let ua = (#[verifier::truncate] (a as u128)) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128;
    let ub = (#[verifier::truncate] (b as u128)) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128;
    assert((a < b) == (ua < ub)) by(bit_vector)
        requires
            ua == ((a as u128) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128),
            ub == ((b as u128) ^ 0x8000_0000_0000_0000_0000_0000_0000_0000u128);
    lemma_wire_key_order_u128(ua, ub);
}

/// Order-preservation identity for [`WireAddress`]: canonical key bytes equal raw 32 bytes verbatim.
pub proof fn lemma_wire_key_order_address(a: WireAddress, b: WireAddress)
    ensures lex_less(a.0@, b.0@) == lex_less(a.spec_encode_key(), b.spec_encode_key()),
{
}

/// Validates a canonical IEEE-754 `f32` wire bit pattern at `bytes[off .. off + 4]`.
///
/// Rejects any non-canonical NaN payload (`!= CANONICAL_F32_NAN_BITS`) with `InvalidFloat` at `off`.
#[inline(always)]
pub fn decode_f32_bits_at(bytes: &[u8], off: u32) -> (result: Result<u32>)
    ensures
        match result {
            Ok(bits) => fixed_fits(bytes@.len() as int, off, 4)
                && f32_bytes_valid(bytes@.subrange(off as int, off as int + 4))
                && bits == spec_u32_le(bytes@.subrange(off as int, off as int + 4)),
            Err(_) => !fixed_fits(bytes@.len() as int, off, 4)
                || !f32_bytes_valid(bytes@.subrange(off as int, off as int + 4)),
        },
    no_unwind
{
    match u32::decode_at(bytes, off) {
        Ok(bits) => {
            let i = off as usize;
            let b0 = bytes[i];
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            let b3 = bytes[i + 3];
            let is_nan = (b3 == 0x7f || b3 == 0xff)
                && b2 >= 0x80
                && (b2 > 0x80 || b1 != 0 || b0 != 0);
            let is_canon = b3 == 0x7f && b2 == 0xc0 && b1 == 0 && b0 == 0;
            proof { reveal(f32_bytes_valid); }
            if is_nan && !is_canon {
                Err(Error::new(ErrorKind::InvalidFloat, off))
            } else {
                Ok(bits)
            }
        },
        Err(e) => Err(e),
    }
}

/// Validates a canonical IEEE-754 `f64` wire bit pattern at `bytes[off .. off + 8]`.
///
/// Rejects any non-canonical NaN payload (`!= CANONICAL_F64_NAN_BITS`) with `InvalidFloat` at `off`.
#[inline(always)]
pub fn decode_f64_bits_at(bytes: &[u8], off: u32) -> (result: Result<u64>)
    ensures
        match result {
            Ok(bits) => fixed_fits(bytes@.len() as int, off, 8)
                && f64_bytes_valid(bytes@.subrange(off as int, off as int + 8))
                && bits == spec_u64_le(bytes@.subrange(off as int, off as int + 8)),
            Err(_) => !fixed_fits(bytes@.len() as int, off, 8)
                || !f64_bytes_valid(bytes@.subrange(off as int, off as int + 8)),
        },
    no_unwind
{
    match u64::decode_at(bytes, off) {
        Ok(bits) => {
            let i = off as usize;
            let b0 = bytes[i];
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            let b3 = bytes[i + 3];
            let b4 = bytes[i + 4];
            let b5 = bytes[i + 5];
            let b6 = bytes[i + 6];
            let b7 = bytes[i + 7];
            let is_nan = (b7 == 0x7f || b7 == 0xff)
                && b6 >= 0xf0
                && (b6 > 0xf0 || b5 != 0 || b4 != 0 || b3 != 0 || b2 != 0 || b1 != 0 || b0 != 0);
            let is_canon = b7 == 0x7f && b6 == 0xf8
                && b5 == 0 && b4 == 0 && b3 == 0 && b2 == 0 && b1 == 0 && b0 == 0;
            proof { reveal(f64_bytes_valid); }
            if is_nan && !is_canon {
                Err(Error::new(ErrorKind::InvalidFloat, off))
            } else {
                Ok(bits)
            }
        },
        Err(e) => Err(e),
    }
}

} // verus!

impl Default for WireAddress {
    #[inline(always)]
    fn default() -> Self {
        Self::ZERO
    }
}

impl From<[u8; 32]> for WireAddress {
    #[inline(always)]
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl From<WireAddress> for [u8; 32] {
    #[inline(always)]
    fn from(addr: WireAddress) -> Self {
        addr.0
    }
}

impl<T> Default for FixedOption<T> {
    #[inline(always)]
    fn default() -> Self {
        Self(None)
    }
}

impl<T> From<Option<T>> for FixedOption<T> {
    #[inline(always)]
    fn from(v: Option<T>) -> Self {
        Self(v)
    }
}

impl<T> From<FixedOption<T>> for Option<T> {
    #[inline(always)]
    fn from(v: FixedOption<T>) -> Self {
        v.0
    }
}
