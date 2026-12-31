//! Verus-verified zero-heap in-place account migration primitives (stale-byte-proof).
//!
//! Enforces:
//! - Rejection of closed tombstones, `FLAG_CLOSED`, and `FLAG_CPI_LOCK` before any mutation.
//! - Overlap-safe tail shifting via [`crate::move_bytes`].
//! - Mandatory zero-fill of `[16 .. new_prefix_len)` (eliminating stale prefix bytes)
//!   and `[new_used_len .. bytes.len())` (eliminating stale trailing spare bytes).
//! - Monotonic `edit_gen` wrapping increment on schema-to-schema migrations.
//! - Writing the 8-byte `new_disc` strictly **last** during publication.

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark, clippy::too_many_arguments)]

#[cfg(verus_only)]
use crate::envelope::{
    bytes_eq_8, header_valid, valid_schema_disc, TOMBSTONE_DISCRIMINATOR, UNINIT_DISCRIMINATOR,
};
use crate::envelope::{parse_header, HEADER_LEN, WIRE_VERSION};
use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
#[cfg(verus_only)]
use crate::words::{le_u16, le_word};
use crate::words::{write_u16, write_u32, Span};
use vstd::prelude::*;

verus! {

/// Verified migration geometry produced by preflight checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigratePlan {
    /// Byte offset where the preserved trailing payload starts in the source buffer (`>= 16` for Blubber accounts).
    pub old_prefix_len: u32,
    /// Active byte length of the source account (`>= old_prefix_len`).
    pub old_used_len: u32,
    /// Byte offset where the preserved trailing payload starts in the destination buffer (`>= 16`).
    pub new_prefix_len: u32,
    /// Total active byte length of the migrated account (`new_prefix_len + (old_used_len - old_prefix_len)`).
    pub new_used_len: u32,
    /// Generation counter written into the migrated header (`old.edit_gen.wrapping_add(1)` for account migrations, `0` for legacy).
    pub next_edit_gen: u16,
}

#[inline(always)]
fn is_valid_disc(disc: &[u8; 8]) -> (valid: bool)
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
        if is_zero {
            assert forall|i: int| 0 <= i < 8 implies #[trigger] disc@[i] == UNINIT_DISCRIMINATOR[i] by {}
        }
        if is_tombstone {
            assert forall|i: int| 0 <= i < 8 implies #[trigger] disc@[i] == TOMBSTONE_DISCRIMINATOR[i] by {}
        }
    }
    !is_zero && !is_tombstone
}

#[inline(always)]
fn is_tombstone_head(bytes: &[u8]) -> (eq: bool)
    requires bytes.len() >= 8,
    ensures eq == bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR),
    no_unwind
{
    let eq = bytes[0] == 0xFF
        && bytes[1] == 0xFF
        && bytes[2] == 0xFF
        && bytes[3] == 0xFF
        && bytes[4] == 0xFF
        && bytes[5] == 0xFF
        && bytes[6] == 0xFF
        && bytes[7] == 0xFF;
    proof {
        if eq {
            assert forall|i: int| 0 <= i < 8 implies #[trigger] bytes@[i] == TOMBSTONE_DISCRIMINATOR[i] by {}
        }
    }
    eq
}

/// Validates all preconditions for migrating a live Blubber account (`Old -> New`) in place.
///
/// Rejects closed accounts, CPI-locked accounts, wrong discriminators, bad versions/flags,
/// invalid target schema parameters, and insufficient capacity, with zero writes.
#[inline]
pub fn preflight_migrate_account(
    bytes: &[u8],
    old_disc: &[u8; 8],
    old_min_len: u32,
    old_is_fixed: bool,
    old_prefix_len: u32,
    new_disc: &[u8; 8],
    new_min_len: u32,
    new_is_fixed: bool,
    new_prefix_len: u32,
) -> (result: Result<MigratePlan>)
    ensures
        match result {
            Ok(plan) => {
                &&& header_valid(bytes@, *old_disc, old_min_len, old_is_fixed)
                &&& valid_schema_disc(*new_disc)
                &&& new_min_len >= HEADER_LEN
                &&& HEADER_LEN <= plan.old_prefix_len <= plan.old_used_len
                &&& plan.old_used_len as usize <= bytes@.len()
                &&& HEADER_LEN <= plan.new_prefix_len <= plan.new_used_len
                &&& plan.new_used_len as int == plan.new_prefix_len as int + (plan.old_used_len as int - plan.old_prefix_len as int)
                &&& plan.new_used_len >= new_min_len
                &&& (!new_is_fixed || plan.new_used_len == new_min_len)
                &&& plan.new_used_len as usize <= bytes@.len()
                &&& plan.next_edit_gen as int == (le_u16(bytes@, 14) + 1) % 65536
            },
            Err(_) => true,
        },
    no_unwind
{
    let old_hdr = match parse_header(bytes, old_disc, old_min_len, old_is_fixed) {
        Ok(h) => h,
        Err(e) => return Err(e),
    };
    if !is_valid_disc(new_disc) || new_min_len < HEADER_LEN || new_prefix_len < HEADER_LEN || old_prefix_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if old_prefix_len > old_hdr.used_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, old_prefix_len));
    }
    let tail_len = old_hdr.used_len - old_prefix_len;
    let new_used_len = match new_prefix_len.checked_add(tail_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if new_used_len < new_min_len || (new_is_fixed && new_used_len != new_min_len) {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    if (new_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, new_used_len));
    }
    Ok(MigratePlan {
        old_prefix_len,
        old_used_len: old_hdr.used_len,
        new_prefix_len,
        new_used_len,
        next_edit_gen: old_hdr.edit_gen.wrapping_add(1),
    })
}

/// Validates all preconditions for migrating a legacy (non-Blubber) account into a Blubber account `New`.
///
/// Rejects closed `[0xFF; 8]` tombstones, invalid target schemas, out-of-bounds spans,
/// and insufficient capacity, with zero writes.
#[inline]
pub fn preflight_migrate_legacy(
    bytes: &[u8],
    old_prefix_len: u32,
    old_used_len: u32,
    new_disc: &[u8; 8],
    new_min_len: u32,
    new_is_fixed: bool,
    new_prefix_len: u32,
) -> (result: Result<MigratePlan>)
    ensures
        match result {
            Ok(plan) => {
                &&& valid_schema_disc(*new_disc)
                &&& new_min_len >= HEADER_LEN
                &&& bytes@.len() >= HEADER_LEN
                &&& !bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR)
                &&& plan.old_prefix_len == old_prefix_len
                &&& plan.old_used_len == old_used_len
                &&& plan.old_prefix_len <= plan.old_used_len
                &&& plan.old_used_len as usize <= bytes@.len()
                &&& HEADER_LEN <= plan.new_prefix_len <= plan.new_used_len
                &&& plan.new_used_len as int == plan.new_prefix_len as int + (plan.old_used_len as int - plan.old_prefix_len as int)
                &&& plan.new_used_len >= new_min_len
                &&& (!new_is_fixed || plan.new_used_len == new_min_len)
                &&& plan.new_used_len as usize <= bytes@.len()
                &&& plan.next_edit_gen == 0
            },
            Err(_) => true,
        },
    no_unwind
{
    if !is_valid_disc(new_disc) || new_min_len < HEADER_LEN || new_prefix_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if is_tombstone_head(bytes) {
        return Err(Error::new(ErrorKind::Closed, 0));
    }
    if old_prefix_len > old_used_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, old_prefix_len));
    }
    if (old_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, old_used_len));
    }
    let tail_len = old_used_len - old_prefix_len;
    let new_used_len = match new_prefix_len.checked_add(tail_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if new_used_len < new_min_len || (new_is_fixed && new_used_len != new_min_len) {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    if (new_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, new_used_len));
    }
    Ok(MigratePlan {
        old_prefix_len,
        old_used_len,
        new_prefix_len,
        new_used_len,
        next_edit_gen: 0,
    })
}

/// Shifts the preserved trailing payload `[old_prefix_len .. old_used_len)` to `new_prefix_len`
/// via [`move_bytes`], then **zero-fills `[16 .. new_prefix_len)`** (eliminating stale prefix bytes)
/// and **zero-fills trailing spare `[new_used_len .. bytes.len())`**.
#[inline]
pub fn prepare_migrate_bytes(bytes: &mut [u8], plan: MigratePlan) -> (result: Result<()>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        result.is_err() ==> final(bytes)@ == old(bytes)@,
        result.is_ok() ==> {
            let tail_len = plan.old_used_len as int - plan.old_prefix_len as int;
            &&& HEADER_LEN <= plan.new_prefix_len <= plan.new_used_len
            &&& plan.new_used_len as int == plan.new_prefix_len as int + tail_len
            &&& plan.old_prefix_len <= plan.old_used_len
            &&& plan.old_used_len as usize <= old(bytes)@.len()
            &&& plan.new_used_len as usize <= old(bytes)@.len()
            // Header [0 .. 16) untouched by byte preparation:
            &&& forall|i: int| 0 <= i < HEADER_LEN as int
                ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            // Exact tail preservation:
            &&& final(bytes)@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
                == old(bytes)@.subrange(plan.old_prefix_len as int, plan.old_used_len as int)
            // Stale-byte elimination: every byte in `[16 .. new_prefix_len)` is guaranteed 0.
            &&& forall|i: int| HEADER_LEN as int <= i < plan.new_prefix_len as int
                ==> #[trigger] final(bytes)@[i] == 0u8
            // Zero stale spare bytes beyond `new_used_len`:
            &&& forall|i: int| plan.new_used_len as int <= i < final(bytes)@.len()
                ==> #[trigger] final(bytes)@[i] == 0u8
        },
{
    if plan.old_prefix_len > plan.old_used_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, plan.old_prefix_len));
    }
    if plan.new_prefix_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (plan.old_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, plan.old_used_len));
    }
    let tail_len = plan.old_used_len - plan.old_prefix_len;
    let expected_new_used = match plan.new_prefix_len.checked_add(tail_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if expected_new_used != plan.new_used_len {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    if (plan.new_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, plan.new_used_len));
    }

    let ghost before = bytes@;
    let span = Span {
        start: plan.old_prefix_len,
        end: plan.old_used_len,
    };
    match move_bytes(bytes, span, plan.new_prefix_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }

    // Zero-fill fixed prefix `[16 .. new_prefix_len)` to eliminate stale bytes.
    let mut i: usize = HEADER_LEN as usize;
    let np = plan.new_prefix_len as usize;
    proof {
        assert(bytes@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
            =~= before.subrange(plan.old_prefix_len as int, plan.old_used_len as int));
    }
    while i < np
        invariant
            np == plan.new_prefix_len as usize,
            HEADER_LEN as usize <= i <= np <= plan.new_used_len as usize <= bytes.len(),
            plan.old_prefix_len <= plan.old_used_len,
            plan.old_used_len as usize <= before.len(),
            bytes@.len() == before.len(),
            forall|k: int| 0 <= k < HEADER_LEN as int ==> #[trigger] bytes@[k] == before[k],
            bytes@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
                == before.subrange(plan.old_prefix_len as int, plan.old_used_len as int),
            forall|k: int| HEADER_LEN as int <= k < i as int ==> #[trigger] bytes@[k] == 0u8,
        decreases np - i,
    {
        let ghost step = bytes@;
        bytes[i] = 0;
        proof {
            assert(bytes@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
                =~= step.subrange(plan.new_prefix_len as int, plan.new_used_len as int));
        }
        i += 1;
    }

    // Zero-fill trailing spare `[new_used_len .. bytes.len())`.
    let mut j: usize = plan.new_used_len as usize;
    let cap = bytes.len();
    while j < cap
        invariant
            HEADER_LEN as usize <= plan.new_prefix_len as usize <= plan.new_used_len as usize <= j <= cap == bytes.len(),
            plan.old_prefix_len <= plan.old_used_len,
            plan.old_used_len as usize <= before.len(),
            bytes@.len() == before.len(),
            forall|k: int| 0 <= k < HEADER_LEN as int ==> #[trigger] bytes@[k] == before[k],
            bytes@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
                == before.subrange(plan.old_prefix_len as int, plan.old_used_len as int),
            forall|k: int| HEADER_LEN as int <= k < plan.new_prefix_len as int ==> #[trigger] bytes@[k] == 0u8,
            forall|k: int| plan.new_used_len as int <= k < j as int ==> #[trigger] bytes@[k] == 0u8,
        decreases cap - j,
    {
        let ghost step = bytes@;
        bytes[j] = 0;
        proof {
            assert(bytes@.subrange(plan.new_prefix_len as int, plan.new_used_len as int)
                =~= step.subrange(plan.new_prefix_len as int, plan.new_used_len as int));
        }
        j += 1;
    }

    Ok(())
}

/// Publishes the migrated 16-byte Blubber header, writing the 8-byte `new_disc` **last**.
///
/// Validates all header invariants before writing a single byte (zero writes on error)
/// and preserves every byte at `>= 16`.
#[inline]
pub fn publish_migrated_header(
    bytes: &mut [u8],
    new_disc: &[u8; 8],
    new_min_len: u32,
    new_is_fixed: bool,
    new_used_len: u32,
    next_edit_gen: u16,
) -> (result: Result<()>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Ok(()) => {
                &&& valid_schema_disc(*new_disc)
                &&& new_min_len >= HEADER_LEN
                &&& header_valid(final(bytes)@, *new_disc, new_min_len, new_is_fixed)
                &&& le_word(final(bytes)@, 8) == new_used_len as int
                &&& final(bytes)@[12] == WIRE_VERSION
                &&& final(bytes)@[13] == 0u8
                &&& le_u16(final(bytes)@, 14) == next_edit_gen as int
                &&& forall|i: int| HEADER_LEN as int <= i < old(bytes)@.len()
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
            Err(_) => final(bytes)@ == old(bytes)@,
        },
    no_unwind
{
    if !is_valid_disc(new_disc) || new_min_len < HEADER_LEN {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if bytes.len() < HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if new_used_len < new_min_len || (new_is_fixed && new_used_len != new_min_len) {
        return Err(Error::new(ErrorKind::UsedLength, 8));
    }
    if (new_used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::Capacity, new_used_len));
    }

    match write_u32(bytes, 8, new_used_len) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    bytes[12] = WIRE_VERSION;
    bytes[13] = 0;
    match write_u16(bytes, 14, next_edit_gen) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    // Write discriminator strictly LAST.
    bytes[0] = new_disc[0];
    bytes[1] = new_disc[1];
    bytes[2] = new_disc[2];
    bytes[3] = new_disc[3];
    bytes[4] = new_disc[4];
    bytes[5] = new_disc[5];
    bytes[6] = new_disc[6];
    bytes[7] = new_disc[7];
    proof {
        assert((0u8 & !crate::envelope::KNOWN_FLAGS_MASK) == 0u8) by(bit_vector);
        assert((0u8 & crate::envelope::FLAG_CLOSED) == 0u8) by(bit_vector);
        assert((0u8 & crate::envelope::FLAG_CPI_LOCK) == 0u8) by(bit_vector);
        assert(!bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR)) by {
            if bytes_eq_8(bytes@, TOMBSTONE_DISCRIMINATOR) {
                assert forall|i: int| 0 <= i < 8 implies new_disc@[i] == TOMBSTONE_DISCRIMINATOR[i] by {
                    assert(bytes@[i] == new_disc@[i]);
                }
            }
        }
    }
    Ok(())
}

} // verus!
