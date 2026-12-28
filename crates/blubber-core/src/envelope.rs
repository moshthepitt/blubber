//! Blubber binary format unified 16-byte account envelope primitives.

#[cfg(verus_only)]
use crate::words::{le_u16, le_word};
use crate::words::{read_contained_u16, read_contained_word, write_u16, write_u32};
use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Fixed byte length of the unified Blubber binary format account envelope header.
pub const HEADER_LEN: u32 = 16;

/// Wire format version stored at envelope byte offset 12.
pub const WIRE_VERSION: u8 = 2;

/// Reserved discriminator written to permanently closed (tombstoned) accounts.
pub const TOMBSTONE_DISCRIMINATOR: [u8; 8] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

/// Reserved all-zero discriminator identifying uninitialized account storage.
pub const UNINIT_DISCRIMINATOR: [u8; 8] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

/// Envelope flag bit 0: account has been permanently closed.
pub const FLAG_CLOSED: u8 = 0x01;

/// Envelope flag bit 1: account is locked across an in-flight CPI.
pub const FLAG_CPI_LOCK: u8 = 0x02;

/// Bitmask of all defined Blubber binary format envelope flag bits (`FLAG_CLOSED | FLAG_CPI_LOCK`).
pub const KNOWN_FLAGS_MASK: u8 = 0x03;

/// Decoded metadata from a validated 16-byte Blubber binary format account envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvelopeHeader {
    /// Active account byte length including the 16-byte envelope header.
    pub used_len: u32,
    /// Envelope flags byte (zero for any openable unlocked account).
    pub flags: u8,
    /// Little-endian wrapping mutation generation counter at bytes `14..16`.
    pub edit_gen: u16,
}

/// Whether two 8-byte discriminators have identical bytes.
pub open spec fn disc_eq_8(a: [u8; 8], b: [u8; 8]) -> bool {
    forall|i: int| 0 <= i < 8 ==> #[trigger] a[i] == b[i]
}

/// Whether the leading 8 bytes of `bytes` match `disc`.
pub open spec fn bytes_eq_8(bytes: Seq<u8>, disc: [u8; 8]) -> bool {
    bytes.len() >= 8 && forall|i: int| 0 <= i < 8 ==> #[trigger] bytes[i] == disc[i]
}

/// Whether `disc` is a legal schema discriminator (neither all-zero nor tombstone).
pub open spec fn valid_schema_disc(disc: [u8; 8]) -> bool {
    !disc_eq_8(disc, UNINIT_DISCRIMINATOR) && !disc_eq_8(disc, TOMBSTONE_DISCRIMINATOR)
}

/// Exact acceptance predicate for [`parse_header`].
pub open spec fn header_valid(
    bytes: Seq<u8>,
    expected_disc: [u8; 8],
    min_account_len: u32,
    is_fixed: bool,
) -> bool {
    &&& valid_schema_disc(expected_disc)
    &&& min_account_len >= HEADER_LEN
    &&& bytes.len() >= HEADER_LEN
    &&& !bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR)
    &&& bytes_eq_8(bytes, expected_disc)
    &&& bytes[12] == WIRE_VERSION
    &&& (bytes[13] & !KNOWN_FLAGS_MASK) == 0
    &&& (bytes[13] & FLAG_CLOSED) == 0
    &&& (bytes[13] & FLAG_CPI_LOCK) == 0
    &&& {
        let used = le_word(bytes, 8);
        min_account_len as int <= used
            && used <= bytes.len()
            && (!is_fixed || used == min_account_len as int)
    }
}

/// Exact ordered fault classification for [`parse_header`].
pub open spec fn header_error(
    bytes: Seq<u8>,
    expected_disc: [u8; 8],
    min_account_len: u32,
    is_fixed: bool,
) -> Error {
    if !valid_schema_disc(expected_disc) || min_account_len < HEADER_LEN {
        Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET }
    } else if bytes.len() < HEADER_LEN {
        Error::Fault { kind: ErrorKind::Truncated, offset: 0 }
    } else if bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR) {
        Error::Fault { kind: ErrorKind::Closed, offset: 0 }
    } else if !bytes_eq_8(bytes, expected_disc) {
        Error::Fault { kind: ErrorKind::Discriminator, offset: 0 }
    } else if bytes[12] != WIRE_VERSION {
        Error::Fault { kind: ErrorKind::UnsupportedVersion, offset: 12 }
    } else if (bytes[13] & !KNOWN_FLAGS_MASK) != 0 {
        Error::Fault { kind: ErrorKind::InvalidFlags, offset: 13 }
    } else if (bytes[13] & FLAG_CLOSED) != 0 {
        Error::Fault { kind: ErrorKind::Closed, offset: 13 }
    } else if (bytes[13] & FLAG_CPI_LOCK) != 0 {
        Error::Fault { kind: ErrorKind::CpiLocked, offset: 13 }
    } else {
        Error::Fault { kind: ErrorKind::UsedLength, offset: 8 }
    }
}

/// Exact iff contract for [`parse_header`].
pub open spec fn parse_header_iff(
    result: Result<EnvelopeHeader>,
    bytes: Seq<u8>,
    expected_disc: [u8; 8],
    min_account_len: u32,
    is_fixed: bool,
) -> bool {
    match result {
        Ok(header) => {
            &&& header_valid(bytes, expected_disc, min_account_len, is_fixed)
            &&& header.used_len as int == le_word(bytes, 8)
            &&& header.flags == bytes[13]
            &&& header.edit_gen as int == le_u16(bytes, 14)
        },
        Err(error) => {
            &&& !header_valid(bytes, expected_disc, min_account_len, is_fixed)
            &&& error == header_error(bytes, expected_disc, min_account_len, is_fixed)
        },
    }
}

/// Exact acceptance predicate for [`init_header`].
pub open spec fn init_header_valid(
    bytes: Seq<u8>,
    disc: [u8; 8],
    used_len: u32,
    min_account_len: u32,
    is_fixed: bool,
) -> bool {
    &&& valid_schema_disc(disc)
    &&& min_account_len >= HEADER_LEN
    &&& bytes.len() >= HEADER_LEN
    &&& !bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR)
    &&& bytes_eq_8(bytes, UNINIT_DISCRIMINATOR)
    &&& min_account_len <= used_len
    &&& used_len as int <= bytes.len()
    &&& (!is_fixed || used_len == min_account_len)
}

/// Exact ordered fault classification for [`init_header`].
pub open spec fn init_header_error(
    bytes: Seq<u8>,
    disc: [u8; 8],
    used_len: u32,
    min_account_len: u32,
    is_fixed: bool,
) -> Error {
    if !valid_schema_disc(disc) || min_account_len < HEADER_LEN {
        Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET }
    } else if bytes.len() < HEADER_LEN {
        Error::Fault { kind: ErrorKind::Truncated, offset: 0 }
    } else if bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR) {
        Error::Fault { kind: ErrorKind::Closed, offset: 0 }
    } else if !bytes_eq_8(bytes, UNINIT_DISCRIMINATOR) {
        Error::Fault { kind: ErrorKind::AlreadyInitialized, offset: 0 }
    } else {
        Error::Fault { kind: ErrorKind::UsedLength, offset: 8 }
    }
}

/// Exact acceptance predicate for [`clear_cpi_lock`].
pub open spec fn clear_lock_valid(bytes: Seq<u8>, expected_disc: [u8; 8]) -> bool {
    &&& valid_schema_disc(expected_disc)
    &&& bytes.len() >= HEADER_LEN
    &&& !bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR)
    &&& bytes_eq_8(bytes, expected_disc)
    &&& bytes[12] == WIRE_VERSION
    &&& (bytes[13] & !KNOWN_FLAGS_MASK) == 0
    &&& (bytes[13] & FLAG_CLOSED) == 0
    &&& (bytes[13] & FLAG_CPI_LOCK) != 0
}

/// Exact ordered fault classification for [`clear_cpi_lock`].
pub open spec fn clear_lock_error(bytes: Seq<u8>, expected_disc: [u8; 8]) -> Error {
    if !valid_schema_disc(expected_disc) {
        Error::Fault { kind: ErrorKind::InvalidSchema, offset: Error::NO_OFFSET }
    } else if bytes.len() < HEADER_LEN {
        Error::Fault { kind: ErrorKind::Truncated, offset: 0 }
    } else if bytes_eq_8(bytes, TOMBSTONE_DISCRIMINATOR) {
        Error::Fault { kind: ErrorKind::Closed, offset: 0 }
    } else if !bytes_eq_8(bytes, expected_disc) {
        Error::Fault { kind: ErrorKind::Discriminator, offset: 0 }
    } else if bytes[12] != WIRE_VERSION {
        Error::Fault { kind: ErrorKind::UnsupportedVersion, offset: 12 }
    } else if (bytes[13] & !KNOWN_FLAGS_MASK) != 0 {
        Error::Fault { kind: ErrorKind::InvalidFlags, offset: 13 }
    } else if (bytes[13] & FLAG_CLOSED) != 0 {
        Error::Fault { kind: ErrorKind::Closed, offset: 13 }
    } else {
        Error::Fault { kind: ErrorKind::InvalidFlags, offset: 13 }
    }
}

#[inline(always)]
fn eq_head8(bytes: &[u8], expected: &[u8; 8]) -> (eq: bool)
    requires bytes.len() >= 8,
    ensures eq == bytes_eq_8(bytes@, *expected),
    no_unwind
{
    let eq = bytes[0] == expected[0]
        && bytes[1] == expected[1]
        && bytes[2] == expected[2]
        && bytes[3] == expected[3]
        && bytes[4] == expected[4]
        && bytes[5] == expected[5]
        && bytes[6] == expected[6]
        && bytes[7] == expected[7];
    proof {
        if eq {
            assert forall|i: int| 0 <= i < 8 implies #[trigger] bytes@[i] == expected@[i] by {}
        }
    }
    eq
}

#[inline(always)]
fn is_valid_schema_disc(disc: &[u8; 8]) -> (valid: bool)
    ensures valid == valid_schema_disc(*disc),
    no_unwind
{
    let is_zero = disc[0] == 0
        && disc[1] == 0
        && disc[2] == 0
        && disc[3] == 0
        && disc[4] == 0
        && disc[5] == 0
        && disc[6] == 0
        && disc[7] == 0;
    let is_tombstone = disc[0] == 0xFF
        && disc[1] == 0xFF
        && disc[2] == 0xFF
        && disc[3] == 0xFF
        && disc[4] == 0xFF
        && disc[5] == 0xFF
        && disc[6] == 0xFF
        && disc[7] == 0xFF;
    proof {
        assert(is_zero == disc_eq_8(*disc, UNINIT_DISCRIMINATOR)) by {
            if is_zero {
                assert forall|i: int| 0 <= i < 8 implies #[trigger] disc@[i] == UNINIT_DISCRIMINATOR[i] by {}
            }
        }
        assert(is_tombstone == disc_eq_8(*disc, TOMBSTONE_DISCRIMINATOR)) by {
            if is_tombstone {
                assert forall|i: int| 0 <= i < 8 implies #[trigger] disc@[i] == TOMBSTONE_DISCRIMINATOR[i] by {}
            }
        }
    }
    !is_zero && !is_tombstone
}

/// Validates and decodes a 16-byte Blubber binary format account envelope.
///
/// Checks schema validity (`InvalidSchema`), header truncation (`Truncated` at 0),
/// tombstone discriminator (`Closed` at 0), discriminator equality (`Discriminator` at 0),
/// wire version (`UnsupportedVersion` at 12), reserved flags (`InvalidFlags` at 13),
/// closed flag (`Closed` at 13), CPI reentrancy lock (`CpiLocked` at 13), and active
/// length bounds (`UsedLength` at 8).
#[inline(always)]
pub fn parse_header(
    bytes: &[u8],
    expected_disc: &[u8; 8],
    min_account_len: u32,
    is_fixed: bool,
) -> (result: Result<EnvelopeHeader>)
    ensures
        parse_header_iff(result, bytes@, *expected_disc, min_account_len, is_fixed),
    no_unwind
{
    if !is_valid_schema_disc(expected_disc) || min_account_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if eq_head8(bytes, &TOMBSTONE_DISCRIMINATOR) {
        return Err(Error::new(ErrorKind::Closed, 0));
    }
    if !eq_head8(bytes, expected_disc) {
        return Err(Error::new(ErrorKind::Discriminator, 0));
    }
    if bytes[12] != WIRE_VERSION {
        return Err(Error::new(ErrorKind::UnsupportedVersion, 12));
    }
    let flags = bytes[13];
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 13));
    }
    if (flags & FLAG_CLOSED) != 0 {
        return Err(Error::new(ErrorKind::Closed, 13));
    }
    if (flags & FLAG_CPI_LOCK) != 0 {
        return Err(Error::new(ErrorKind::CpiLocked, 13));
    }
    let used_len = read_contained_word(bytes, 8);
    if used_len < min_account_len
        || (used_len as usize) > bytes.len()
        || (is_fixed && used_len != min_account_len)
    {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    let edit_gen = read_contained_u16(bytes, 14);
    Ok(EnvelopeHeader {
        used_len,
        flags,
        edit_gen,
    })
}

/// Initializes a zeroed 16-byte Blubber binary format account envelope.
///
/// Validates all preconditions before writing a single byte (zero writes on error):
/// rejects invalid schema parameters (`InvalidSchema`), short buffers (`Truncated` at 0),
/// closed tombstones (`Closed` at 0), already-initialized buffers (`AlreadyInitialized` at 0),
/// and invalid `used_len` (`UsedLength` at 8). On success writes
/// `[disc: 8][used_len: 4 LE][2u8][0u8][0u16 LE]` and leaves bytes `>= 16` untouched.
#[inline(always)]
pub fn init_header(
    bytes: &mut [u8],
    disc: &[u8; 8],
    used_len: u32,
    min_account_len: u32,
    is_fixed: bool,
) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => {
                &&& init_header_valid(old(bytes)@, *disc, used_len, min_account_len, is_fixed)
                &&& final(bytes)@.len() == old(bytes)@.len()
                &&& bytes_eq_8(final(bytes)@, *disc)
                &&& le_word(final(bytes)@, 8) == used_len as int
                &&& final(bytes)@[12] == WIRE_VERSION
                &&& final(bytes)@[13] == 0
                &&& le_u16(final(bytes)@, 14) == 0
                &&& header_valid(final(bytes)@, *disc, min_account_len, is_fixed)
                &&& forall|i: int| 16 <= i < old(bytes)@.len()
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(error) => {
                &&& !init_header_valid(old(bytes)@, *disc, used_len, min_account_len, is_fixed)
                &&& error == init_header_error(
                    old(bytes)@, *disc, used_len, min_account_len, is_fixed,
                )
                &&& final(bytes)@ == old(bytes)@
            },
        },
    no_unwind
{
    if !is_valid_schema_disc(disc) || min_account_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if eq_head8(bytes, &TOMBSTONE_DISCRIMINATOR) {
        return Err(Error::new(ErrorKind::Closed, 0));
    }
    if !eq_head8(bytes, &UNINIT_DISCRIMINATOR) {
        return Err(Error::new(ErrorKind::AlreadyInitialized, 0));
    }
    if used_len < min_account_len
        || (used_len as usize) > bytes.len()
        || (is_fixed && used_len != min_account_len)
    {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    bytes[0] = disc[0];
    bytes[1] = disc[1];
    bytes[2] = disc[2];
    bytes[3] = disc[3];
    bytes[4] = disc[4];
    bytes[5] = disc[5];
    bytes[6] = disc[6];
    bytes[7] = disc[7];
    match write_u32(bytes, 8, used_len) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    bytes[12] = WIRE_VERSION;
    bytes[13] = 0;
    match write_u16(bytes, 14, 0) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    proof {
        assert((0u8 & !KNOWN_FLAGS_MASK) == 0u8) by(bit_vector);
        assert((0u8 & FLAG_CLOSED) == 0u8) by(bit_vector);
        assert((0u8 & FLAG_CPI_LOCK) == 0u8) by(bit_vector);
        assert(!bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR)) by {
            if bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR) {
                assert forall|i: int| 0 <= i < 8 implies disc@[i] == TOMBSTONE_DISCRIMINATOR[i] by {
                    assert(bytes@[i] == disc@[i]);
                }
            }
        }
    }
    Ok(())
}

/// Sets [`FLAG_CPI_LOCK`] on a valid, unlocked Blubber binary format envelope.
///
/// Validates the full envelope via [`parse_header`] before mutating byte 13.
/// Every error leaves the entire buffer untouched; success modifies only byte 13.
#[inline(always)]
pub fn set_cpi_lock(
    bytes: &mut [u8],
    expected_disc: &[u8; 8],
    min_account_len: u32,
    is_fixed: bool,
) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => {
                &&& header_valid(old(bytes)@, *expected_disc, min_account_len, is_fixed)
                &&& final(bytes)@.len() == old(bytes)@.len()
                &&& final(bytes)@[13] == (old(bytes)@[13] | FLAG_CPI_LOCK)
                &&& (final(bytes)@[13] & FLAG_CPI_LOCK) != 0
                &&& (final(bytes)@[13] & !KNOWN_FLAGS_MASK) == 0
                &&& (final(bytes)@[13] & FLAG_CLOSED) == 0
                &&& forall|i: int| 0 <= i < old(bytes)@.len() && i != 13
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(error) => {
                &&& !header_valid(old(bytes)@, *expected_disc, min_account_len, is_fixed)
                &&& error == header_error(
                    old(bytes)@, *expected_disc, min_account_len, is_fixed,
                )
                &&& final(bytes)@ == old(bytes)@
            },
        },
    no_unwind
{
    match parse_header(bytes, expected_disc, min_account_len, is_fixed) {
        Ok(_) => {},
        Err(error) => return Err(error),
    }
    let prev = bytes[13];
    let next = prev | FLAG_CPI_LOCK;
    bytes[13] = next;
    proof {
        assert(
            ((next & FLAG_CPI_LOCK) != 0u8)
                && ((next & !KNOWN_FLAGS_MASK) == 0u8)
                && ((next & FLAG_CLOSED) == 0u8)
        ) by(bit_vector)
            requires
                next == (prev | FLAG_CPI_LOCK),
                (prev & !KNOWN_FLAGS_MASK) == 0u8,
                (prev & FLAG_CLOSED) == 0u8;
    }
    Ok(())
}

/// Clears [`FLAG_CPI_LOCK`] on a locked Blubber binary format envelope after CPI return.
///
/// Validates schema discriminator, envelope length, tombstone/discriminator match,
/// wire version, reserved flag bits, `FLAG_CLOSED`, and that `FLAG_CPI_LOCK` is
/// currently set (`InvalidFlags` at 13 if unlocked) before clearing bit 1.
/// Every error leaves the entire buffer untouched; success modifies only byte 13.
#[inline(always)]
pub fn clear_cpi_lock(bytes: &mut [u8], expected_disc: &[u8; 8]) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => {
                &&& clear_lock_valid(old(bytes)@, *expected_disc)
                &&& final(bytes)@.len() == old(bytes)@.len()
                &&& final(bytes)@[13] == (old(bytes)@[13] & !FLAG_CPI_LOCK)
                &&& (final(bytes)@[13] & FLAG_CPI_LOCK) == 0
                &&& (final(bytes)@[13] & !KNOWN_FLAGS_MASK) == 0
                &&& (final(bytes)@[13] & FLAG_CLOSED) == 0
                &&& forall|i: int| 0 <= i < old(bytes)@.len() && i != 13
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(error) => {
                &&& !clear_lock_valid(old(bytes)@, *expected_disc)
                &&& error == clear_lock_error(old(bytes)@, *expected_disc)
                &&& final(bytes)@ == old(bytes)@
            },
        },
    no_unwind
{
    if !is_valid_schema_disc(expected_disc) {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if eq_head8(bytes, &TOMBSTONE_DISCRIMINATOR) {
        return Err(Error::new(ErrorKind::Closed, 0));
    }
    if !eq_head8(bytes, expected_disc) {
        return Err(Error::new(ErrorKind::Discriminator, 0));
    }
    if bytes[12] != WIRE_VERSION {
        return Err(Error::new(ErrorKind::UnsupportedVersion, 12));
    }
    let prev = bytes[13];
    if (prev & !KNOWN_FLAGS_MASK) != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 13));
    }
    if (prev & FLAG_CLOSED) != 0 {
        return Err(Error::new(ErrorKind::Closed, 13));
    }
    if (prev & FLAG_CPI_LOCK) == 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 13));
    }
    let next = prev & !FLAG_CPI_LOCK;
    bytes[13] = next;
    proof {
        assert(
            ((next & FLAG_CPI_LOCK) == 0u8)
                && ((next & !KNOWN_FLAGS_MASK) == 0u8)
                && ((next & FLAG_CLOSED) == 0u8)
        ) by(bit_vector)
            requires
                next == (prev & !FLAG_CPI_LOCK),
                (prev & !KNOWN_FLAGS_MASK) == 0u8,
                (prev & FLAG_CLOSED) == 0u8;
    }
    Ok(())
}

/// Writes the permanent Blubber binary format closed tombstone into bytes `0..16`.
///
/// Writes `[0xFF; 8]` discriminator, `used_len = 0`, `ver = 2`,
/// `flags = FLAG_CLOSED`, `edit_gen = 0`, leaving bytes `>= 16` untouched.
/// Rejects buffers shorter than 16 bytes with `Truncated` at offset 0 without writing.
#[inline(always)]
pub fn write_tombstone(bytes: &mut [u8]) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => {
                &&& old(bytes)@.len() >= HEADER_LEN
                &&& final(bytes)@.len() == old(bytes)@.len()
                &&& bytes_eq_8(final(bytes)@, TOMBSTONE_DISCRIMINATOR)
                &&& le_word(final(bytes)@, 8) == 0
                &&& final(bytes)@[12] == WIRE_VERSION
                &&& final(bytes)@[13] == FLAG_CLOSED
                &&& le_u16(final(bytes)@, 14) == 0
                &&& forall|i: int| 16 <= i < old(bytes)@.len()
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(error) => {
                &&& old(bytes)@.len() < HEADER_LEN
                &&& error == (Error::Fault { kind: ErrorKind::Truncated, offset: 0 })
                &&& final(bytes)@ == old(bytes)@
            },
        },
    no_unwind
{
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    bytes[0] = 0xFF;
    bytes[1] = 0xFF;
    bytes[2] = 0xFF;
    bytes[3] = 0xFF;
    bytes[4] = 0xFF;
    bytes[5] = 0xFF;
    bytes[6] = 0xFF;
    bytes[7] = 0xFF;
    match write_u32(bytes, 8, 0) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    bytes[12] = WIRE_VERSION;
    bytes[13] = FLAG_CLOSED;
    match write_u16(bytes, 14, 0) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    Ok(())
}

/// Wrapping-increments the little-endian `edit_gen` counter at bytes `14..16`.
///
/// Returns the new generation counter. Leaves all bytes outside `14..16` untouched.
/// Rejects buffers shorter than 16 bytes with `Truncated` at offset 0 without writing.
#[inline(always)]
pub fn bump_edit_gen(bytes: &mut [u8]) -> (result: Result<u16>)
    ensures
        match result {
            Ok(next) => {
                &&& old(bytes)@.len() >= HEADER_LEN
                &&& final(bytes)@.len() == old(bytes)@.len()
                &&& next as int == (le_u16(old(bytes)@, 14) + 1) % 65536
                &&& le_u16(final(bytes)@, 14) == next as int
                &&& forall|i: int| 0 <= i < old(bytes)@.len() && !(14 <= i < 16)
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(error) => {
                &&& old(bytes)@.len() < HEADER_LEN
                &&& error == (Error::Fault { kind: ErrorKind::Truncated, offset: 0 })
                &&& final(bytes)@ == old(bytes)@
            },
        },
    no_unwind
{
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let prev = read_contained_u16(bytes, 14);
    let next = prev.wrapping_add(1);
    match write_u16(bytes, 14, next) {
        Ok(()) => Ok(next),
        Err(error) => Err(error),
    }
}

}
