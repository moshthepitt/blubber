//! Zero-heap backward/forward in-place migration and suffix transformation helpers.
//!
//! Every entry point validates all preconditions before writing byte 0 (zero writes on `Err`),
//! shifts bytes through Verus-verified [`blubber_core::move_bytes`], allocates zero heap memory,
//! and writes the 8-byte account discriminator **last**.

use blubber_core::envelope::{
    self as env, HEADER_LEN as HDR, TOMBSTONE_DISCRIMINATOR as TOMB, UNINIT_DISCRIMINATOR as UNINIT,
};
use blubber_core::{checked_u32, move_bytes, Error, ErrorKind as K, Result, Span};

use crate::schema::{Account, Kind};

struct S<'a>(u32, u32, u32, &'a [u8; 8], u32, bool);

fn chk(ok: bool, k: K, o: u32) -> Result<()> {
    ok.then_some(()).ok_or_else(|| Error::new(k, o))
}

fn add_u32(a: u32, b: u32) -> Result<u32> {
    a.checked_add(b)
        .ok_or_else(|| Error::new(K::ArithmeticOverflow, Error::NO_OFFSET))
}

fn chk_schema(disc: &[u8; 8], min: u32) -> Result<()> {
    let ok = *disc != UNINIT && *disc != TOMB && min >= HDR;
    chk(ok, K::InvalidSchema, Error::NO_OFFSET)
}

fn chk_used(used: u32, min: u32, cap: usize, fixed: bool) -> Result<()> {
    chk(used >= min && (!fixed || used == min), K::UsedLength, 8)?;
    chk((used as usize) <= cap, K::Capacity, used)
}

fn publish(bytes: &mut [u8], disc: &[u8; 8], used: u32) {
    bytes[8..12].copy_from_slice(&used.to_le_bytes());
    bytes[12] = env::WIRE_VERSION;
    bytes[13..16].fill(0);
    bytes[0..8].copy_from_slice(disc);
}

fn preflight_transform(bytes: &[u8], s: &S<'_>) -> Result<u32> {
    let S(old_p, old_u, new_p, disc, min, fixed) = *s;
    chk_schema(disc, min)?;
    chk(new_p >= HDR, K::InvalidSchema, Error::NO_OFFSET)?;
    let cap = checked_u32(bytes.len())?;
    chk(!(bytes.len() >= 8 && bytes[..8] == TOMB), K::Closed, 0)?;
    chk(old_p <= old_u, K::InvalidBoundary, old_p)?;
    chk(old_u <= cap, K::Truncated, old_u)?;
    let used = add_u32(new_p, old_u - old_p)?;
    chk_used(used, min, bytes.len(), fixed)?;
    Ok(used)
}

fn commit_transform(
    bytes: &mut [u8],
    s: &S<'_>,
    used: u32,
    f: impl FnOnce(&mut [u8]),
) -> Result<u32> {
    let span = Span {
        start: s.0,
        end: s.1,
    };
    move_bytes(bytes, span, s.2)?;
    f(&mut bytes[HDR as usize..s.2 as usize]);
    publish(bytes, s.3, used);
    Ok(used)
}

/// Transforms an account buffer in place with zero heap allocation and zero writes on error.
///
/// Replaces `[0 .. old_prefix_len)` with a 16-byte account header plus
/// `new_prefix_len - 16` fixed bytes written by `write_fixed_prefix`, preserving
/// `[old_prefix_len .. old_used_len)` at `new_prefix_len` via [`blubber_core::move_bytes`],
/// and writing `new_disc` **last**.
#[allow(clippy::too_many_arguments)]
pub fn transform_in_place(
    bytes: &mut [u8],
    old_prefix_len: u32,
    old_used_len: u32,
    new_prefix_len: u32,
    new_disc: &[u8; 8],
    min_account_len: u32,
    is_fixed: bool,
    write_fixed_prefix: impl FnOnce(&mut [u8]),
) -> Result<u32> {
    let (op, ou, np) = (old_prefix_len, old_used_len, new_prefix_len);
    let s = S(op, ou, np, new_disc, min_account_len, is_fixed);
    let used = preflight_transform(bytes, &s)?;
    commit_transform(bytes, &s, used, write_fixed_prefix)
}

/// Migrates a same-PDA legacy prefix + preserved trailing payload in place into a Blubber
/// [`Account`] `A` with zero heap allocation and zero writes on error.
pub fn migrate_from_prefix<A: Account, T>(
    bytes: &mut [u8],
    old_prefix_len: u32,
    old_used_len: u32,
    parse_legacy: impl FnOnce(&[u8]) -> Result<T>,
    write_fixed: impl FnOnce(T, &mut [u8]),
) -> Result<u32> {
    let new_p = add_u32(HDR, checked_u32(A::FIXED_PREFIX_LEN)?)?;
    let fixed = matches!(A::KIND, Kind::Fixed);
    let (op, ou) = (old_prefix_len, old_used_len);
    let s = S(op, ou, new_p, &A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN, fixed);
    let used = preflight_transform(bytes, &s)?;
    let parsed = parse_legacy(&bytes[..op as usize])?;
    commit_transform(bytes, &s, used, |d| write_fixed(parsed, d))
}

/// Encodes a fresh Blubber [`Account`] `A` over an existing/legacy slice `bytes`,
/// validating preconditions up front and writing `A::DISCRIMINATOR` **last**.
pub fn write_migrated_slice<A: Account>(bytes: &mut [u8], init: A::Init<'_>) -> Result<u32> {
    chk_schema(&A::DISCRIMINATOR, A::MIN_ACCOUNT_LEN)?;
    chk(bytes.len() >= HDR as usize, K::Truncated, 0)?;
    chk(bytes[..8] != TOMB, K::Closed, 0)?;
    let used = add_u32(HDR, A::measure(&init)?)?;
    let fixed = matches!(A::KIND, Kind::Fixed);
    chk_used(used, A::MIN_ACCOUNT_LEN, bytes.len(), fixed)?;
    A::encode(&init, &mut bytes[HDR as usize..used as usize])?;
    publish(bytes, &A::DISCRIMINATOR, used);
    Ok(used)
}
