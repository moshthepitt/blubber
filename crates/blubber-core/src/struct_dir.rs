//! Verus-verified struct variable-field directory resolution, sibling-framed updates,
//! and `sol_memmove`-backed suffix parking.

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark)]

use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
use crate::splice::{splice_region, splice_reserve, DirRun};
#[cfg(verus_only)]
use crate::words::le_word;
use crate::words::{read_u32, Span};
use vstd::prelude::*;

verus! {

/// Byte length of a struct variable-field directory (`4 * (var_count - 1)` for `var_count >= 1`).
pub open spec fn spec_struct_dir_len(var_count: u16) -> int {
    if var_count <= 1 { 0 } else { (var_count as int - 1) * 4 }
}

/// Relative byte span of variable field `ord` inside a struct whose variable region
/// occupies `var[0..var_used]` (`var_count >= 1`).
pub open spec fn spec_var_field_span(
    var: Seq<u8>,
    var_count: u16,
    var_used: int,
    ord: u16,
) -> Span {
    let dir_len = spec_struct_dir_len(var_count);
    let rel_start = if ord == 0 { 0int } else { le_word(var, (ord as int - 1) * 4) };
    let rel_end = if ord as int + 1 == var_count as int {
        var_used - dir_len
    } else {
        le_word(var, ord as int * 4)
    };
    Span {
        start: (dir_len + rel_start) as u32,
        end: (dir_len + rel_end) as u32,
    }
}

/// Resolves the byte span `[start, end)` of variable field `ord` inside a struct's variable region
/// `var[0..var_used]` (`var_count >= 1`), relative to `var` (`offset 0` = start of directory).
///
/// Validates directory bounds, ordering (`start <= end`), and containment (`end <= var_used`).
#[inline]
pub fn var_field_span(
    var: &[u8],
    var_count: u16,
    var_used: u32,
    ord: u16,
) -> (result: Result<Span>)
    ensures
        match result {
            Ok(s) => {
                let dir_len = spec_struct_dir_len(var_count);
                &&& var_count >= 1
                &&& ord < var_count
                &&& (var_used as usize) <= var@.len()
                &&& dir_len <= s.start <= s.end <= var_used
                &&& s == spec_var_field_span(var@, var_count, var_used as int, ord)
            },
            Err(_) => true,
        },
    no_unwind
{
    if var_count == 0 {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if ord >= var_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    if (var_used as usize) > var.len() {
        return Err(Error::new(ErrorKind::Truncated, var_used));
    }
    let dir_len: u32 = ((var_count - 1) as u32) * 4;
    if dir_len > var_used {
        return Err(Error::new(ErrorKind::Truncated, dir_len));
    }
    let payload_len = var_used - dir_len;
    let rel_start = if ord == 0 {
        0u32
    } else {
        let off = ((ord - 1) as u32) * 4;
        match read_u32(var, off) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    let rel_end = if ord + 1 == var_count {
        payload_len
    } else {
        let off = (ord as u32) * 4;
        match read_u32(var, off) {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
    if rel_start > rel_end || rel_end > payload_len {
        return Err(Error::new(ErrorKind::InvalidBoundary, dir_len));
    }
    let start = dir_len + rel_start;
    let end = dir_len + rel_end;
    Ok(Span { start, end })
}

/// Builds the ancestor [`DirRun`] for patching struct variable-field directory entries `[ord .. var_count - 1)`
/// inside a struct whose variable region starts at `struct_var_start` and ends at `region_end`.
///
/// Returns `Ok(None)` when `ord + 1 == var_count` (the final variable field has an elided end).
#[inline]
pub fn struct_anc_run(
    struct_var_start: u32,
    ord: u16,
    var_count: u16,
    region_end: u32,
) -> (result: Result<Option<DirRun>>)
    ensures
        match result {
            Ok(None) => var_count >= 1 && ord + 1 == var_count,
            Ok(Some(run)) => {
                let dir_len = spec_struct_dir_len(var_count);
                &&& var_count >= 2
                &&& (ord as int) + 1 < var_count as int
                &&& struct_var_start as int + dir_len <= region_end as int
                &&& run == DirRun {
                    offset: (struct_var_start as int + (ord as int) * 4) as u32,
                    count: (var_count as int - 1 - ord as int) as u32,
                    stride: 4,
                    payload_len: (region_end as int - struct_var_start as int - dir_len) as u32,
                    check_monotone: true,
                    is_u16: false,
                }
            },
            Err(_) => true,
        },
    no_unwind
{
    if var_count == 0 {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if ord >= var_count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let dir_len: u32 = ((var_count - 1) as u32) * 4;
    let payload_start = match struct_var_start.checked_add(dir_len) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, struct_var_start)),
    };
    if payload_start > region_end {
        return Err(Error::new(ErrorKind::Truncated, struct_var_start));
    }
    if ord + 1 == var_count {
        return Ok(None);
    }
    let run_off = match struct_var_start.checked_add((ord as u32) * 4) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, struct_var_start)),
    };
    let count = (var_count - 1 - ord) as u32;
    let payload_len = region_end - payload_start;
    Ok(Some(DirRun::new_u32(run_off, count, 4, payload_len, true)))
}

/// Rebases a `var`-relative splice error by `fixed_base`, preserving account-relative `Capacity` offsets.
#[inline(always)]
pub(crate) fn rebase_splice_err(e: Error, fixed_base: u32) -> (result: Error)
    no_unwind
{
    match e {
        Error::Fault { kind: ErrorKind::Capacity, .. } => e,
        _ => e.rebase(fixed_base),
    }
}

/// Replaces top-level variable field `ord` in an account buffer `bytes` whose fixed prefix
/// (including the 16-byte header) has byte length `fixed_base`, updating `used_len` and
/// patching the struct directory via [`splice_region`].
///
/// Guarantees:
/// - Zero writes on any error (`final(bytes)@ == old(bytes)@`, `*final(used_len) == *old(used_len)`).
/// - Fixed prefix `[0 .. fixed_base)` is 100% untouched.
/// - Replaced field contains exact `new_bytes`.
/// - All trailing variable bytes after field `ord` are preserved verbatim at their shifted offset.
#[inline]
pub fn replace_var_field(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    new_bytes: &[u8],
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok(next_used) => {
                let old_var = old(bytes)@.subrange(fixed_base as int, old(bytes)@.len() as int);
                let old_span = spec_var_field_span(old_var, var_count, (*old(used_len) - fixed_base) as int, ord);
                let new_start = fixed_base as int + old_span.start as int;
                let new_end = new_start + new_bytes@.len() as int;
                &&& *final(used_len) == next_used
                &&& var_count >= 1 && ord < var_count
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& next_used as int == *old(used_len) as int + new_bytes@.len() as int - (old_span.end as int - old_span.start as int)
                &&& new_end <= next_used as int
                &&& final(bytes)@.subrange(new_start, new_end) == new_bytes@
                &&& final(bytes)@.subrange(new_end, next_used as int)
                    == old(bytes)@.subrange(fixed_base as int + old_span.end as int, *old(used_len) as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let ghost pre_var = var@;
    let res = match run_opt {
        Some(run) => {
            let runs = [run];
            splice_region(used_len, fixed_base, var, span, new_bytes, None, &runs)
        },
        None => {
            let runs: [DirRun; 0] = [];
            splice_region(used_len, fixed_base, var, span, new_bytes, None, &runs)
        },
    };
    match res {
        Ok(next_used) => {
            proof {
                let ns = fixed_base as int + span.start as int;
                let ne = ns + new_bytes@.len() as int;
                assert(bytes@.subrange(ns, ne) =~= var@.subrange(span.start as int, span.start as int + new_bytes@.len() as int));
                assert(bytes@.subrange(ne, next_used as int)
                    =~= var@.subrange(span.start as int + new_bytes@.len() as int, (next_used - fixed_base) as int));
                assert(old(bytes)@.subrange(fixed_base as int + span.end as int, *old(used_len) as int)
                    =~= pre_var.subrange(span.end as int, var_used as int));
            }
            Ok(next_used)
        },
        Err(e) => Err(rebase_splice_err(e, fixed_base)),
    }
}

/// Reserves a `new_len`-byte slot for top-level variable field `ord` inside an account buffer `bytes`
/// (`fixed_base` includes the 16-byte header), returning `(new_used_len, absolute_slot_span)`.
///
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn reserve_var_field(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    new_len: u32,
) -> (result: Result<(u32, Span)>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, abs_slot)) => {
                let old_var = old(bytes)@.subrange(fixed_base as int, old(bytes)@.len() as int);
                let old_span = spec_var_field_span(old_var, var_count, (*old(used_len) - fixed_base) as int, ord);
                &&& *final(used_len) == next_used
                &&& var_count >= 1 && ord < var_count
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& next_used as int == *old(used_len) as int + new_len as int - (old_span.end as int - old_span.start as int)
                &&& abs_slot.start as int == fixed_base as int + old_span.start as int
                &&& fixed_base <= abs_slot.start <= abs_slot.end <= next_used
                &&& abs_slot.end - abs_slot.start == new_len
                &&& final(bytes)@.subrange(abs_slot.end as int, next_used as int)
                    == old(bytes)@.subrange(fixed_base as int + old_span.end as int, *old(used_len) as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let ghost pre_var = var@;
    let slot = match run_opt {
        Some(run) => {
            let runs = [run];
            match splice_reserve(used_len, fixed_base, var, span, new_len, None, &runs) {
                Ok(s) => s,
                Err(e) => return Err(rebase_splice_err(e, fixed_base)),
            }
        },
        None => {
            let runs: [DirRun; 0] = [];
            match splice_reserve(used_len, fixed_base, var, span, new_len, None, &runs) {
                Ok(s) => s,
                Err(e) => return Err(rebase_splice_err(e, fixed_base)),
            }
        },
    };
    let abs_start = fixed_base + slot.start;
    let abs_end = fixed_base + slot.end;
    proof {
        assert(bytes@.subrange(abs_end as int, *used_len as int)
            =~= var@.subrange(slot.end as int, (*used_len - fixed_base) as int));
        assert(old(bytes)@.subrange(fixed_base as int + span.end as int, *old(used_len) as int)
            =~= pre_var.subrange(span.end as int, var_used as int));
    }
    Ok((*used_len, Span { start: abs_start, end: abs_end }))
}

/// Parks the active suffix `var[field_end .. var_used]` at the very end of `var` using
/// overlap-safe [`move_bytes`] (`sol_memmove`), returning `parked_start = var.len() - suffix`.
///
/// Replaces the slow `O(N)` `slice::reverse` rotation, preserving `[0 .. field_end)`
/// untouched and placing an exact copy of `[field_end .. var_used)` at `[parked_start .. var.len())`.
#[inline]
pub fn park_suffix(var: &mut [u8], field_end: u32, var_used: u32) -> (result: Result<u32>)
    ensures
        final(var)@.len() == old(var)@.len(),
        match result {
            Err(_) => final(var)@ == old(var)@,
            Ok(parked) => {
                let suffix = var_used as int - field_end as int;
                &&& field_end <= var_used
                &&& (var_used as usize) <= old(var)@.len()
                &&& old(var)@.len() <= u32::MAX
                &&& parked as int == old(var)@.len() - suffix
                &&& field_end <= parked
                &&& final(var)@.subrange(0, field_end as int) == old(var)@.subrange(0, field_end as int)
                &&& final(var)@.subrange(parked as int, final(var)@.len() as int)
                    == old(var)@.subrange(field_end as int, var_used as int)
            },
        },
{
    if var.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let cap = var.len() as u32;
    if field_end > var_used {
        return Err(Error::new(ErrorKind::InvalidBoundary, field_end));
    }
    if var_used > cap {
        return Err(Error::new(ErrorKind::Truncated, var_used));
    }
    let suffix = var_used - field_end;
    let parked = cap - suffix;
    match move_bytes(var, Span { start: field_end, end: var_used }, parked) {
        Ok(()) => {
            proof {
                assert(var@.subrange(0, field_end as int) =~= old(var)@.subrange(0, field_end as int));
                assert(var@.subrange(parked as int, var@.len() as int)
                    =~= old(var)@.subrange(field_end as int, var_used as int));
            }
            Ok(parked)
        },
        Err(e) => Err(e),
    }
}

/// Unparks a previously parked suffix `var[parked .. var.len()]` back to `new_field_end`
/// via overlap-safe [`move_bytes`] (`sol_memmove`), preserving `[0 .. new_field_end)` verbatim.
#[inline]
pub fn unpark_suffix(var: &mut [u8], parked: u32, new_field_end: u32) -> (result: Result<()>)
    ensures
        final(var)@.len() == old(var)@.len(),
        result.is_ok() == (old(var)@.len() <= u32::MAX && new_field_end <= parked && (parked as usize) <= old(var)@.len()),
        match result {
            Err(_) => final(var)@ == old(var)@,
            Ok(()) => {
                let suffix = old(var)@.len() - parked as int;
                &&& old(var)@.len() <= u32::MAX
                &&& new_field_end <= parked <= old(var)@.len()
                &&& final(var)@.subrange(0, new_field_end as int) == old(var)@.subrange(0, new_field_end as int)
                &&& final(var)@.subrange(new_field_end as int, new_field_end as int + suffix)
                    == old(var)@.subrange(parked as int, old(var)@.len() as int)
            },
        },
{
    if var.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let cap = var.len() as u32;
    if parked > cap || new_field_end > parked {
        return Err(Error::new(ErrorKind::InvalidBoundary, new_field_end));
    }
    match move_bytes(var, Span { start: parked, end: cap }, new_field_end) {
        Ok(()) => {
            proof {
                let suffix = cap as int - parked as int;
                assert(var@.subrange(0, new_field_end as int) =~= old(var)@.subrange(0, new_field_end as int));
                assert(var@.subrange(new_field_end as int, new_field_end as int + suffix)
                    =~= old(var)@.subrange(parked as int, cap as int));
            }
            Ok(())
        },
        Err(e) => Err(e),
    }
}

} // verus!
