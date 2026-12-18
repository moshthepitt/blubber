//! Split-borrow byte splicer for format 1 variable regions.
//!
//! Operates directly on the variable region slice (`var: &mut [u8]`) starting at
//! `fixed_base = 12 + FIXED`, updating `*used_len` atomically after all preflight
//! checks succeed:
//! - **Theorem A (`no_unwind` + zero write on `Err`):** Every admission, capacity,
//!   monotonicity, and arithmetic check completes before the first byte write.
//!   Any `Err` leaves `*used_len` and `var` byte-for-byte unchanged.
//! - **Theorem B (exact frame & replacement):** On `Ok`, the replacement bytes land
//!   at `[target.start .. target.start + replacement.len()]`, the suffix
//!   `[target.end .. old_var_used]` shifts by `delta`, all untouched bytes above
//!   `max(old_var_used, new_var_used)` remain untouched, and `*used_len` publishes
//!   the exact new account length.

// Verus `no_unwind` forbids `?` (`FromResidual` lacks a `no_unwind` vstd spec).
#![allow(clippy::question_mark)]

use crate::encode::primitives::encode_bytes;
use crate::moves::move_bytes;
#[cfg(verus_only)]
use crate::words::le_word;
use crate::words::{directory_word, write_directory_word, write_u32};
use crate::{Error, ErrorKind, Result, Span};
use vstd::prelude::*;

verus! {

/// One strided directory run of `u32` end offsets strictly preceding the edit point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirRun {
    /// Byte offset of the first `u32` word relative to `var`.
    pub offset: u32,
    /// Number of `u32` words to patch.
    pub count: u32,
    /// Byte stride between consecutive words (`4` for lists/structs, `key_width + 4` for maps).
    pub stride: u32,
    /// Current payload length bounding every word in this run before shifting.
    pub payload_len: u32,
    /// Whether this run's words must be monotone non-decreasing (`prev <= old`).
    pub check_monotone: bool,
}

/// Optional collection count-word update strictly preceding the edit point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountPatch {
    /// Byte offset of the `u32` count word relative to `var`.
    pub offset: u32,
    /// Replacement count value.
    pub new_count: u32,
}

/// Every word in `run` lies within `[0, limit)` without wire overflow.
pub open spec fn dir_run_within(run: DirRun, limit: int) -> bool {
    &&& run.stride >= 4
    &&& if run.count == 0 {
            true
        } else {
            let last = run.offset as int + (run.count as int - 1) * run.stride as int;
            &&& last + 4 <= limit
            &&& last + 4 <= u32::MAX
        }
}

/// Every word in `run` fits `payload_len`, is monotone when requested, and survives `+ delta`.
pub open spec fn dir_run_admissible(bytes: Seq<u8>, run: DirRun, delta: int) -> bool {
    &&& forall|i: int| 0 <= i < run.count ==> {
            let w = #[trigger] le_word(bytes, run.offset as int + i * run.stride as int);
            &&& w <= run.payload_len
            &&& 0 <= w + delta <= u32::MAX
        }
    &&& (run.check_monotone ==> forall|i: int| 1 <= i < run.count ==> {
            let prev = le_word(bytes, run.offset as int + (i - 1) * run.stride as int);
            let curr = #[trigger] le_word(bytes, run.offset as int + i * run.stride as int);
            prev <= curr
        })
}

/// Non-overlapping check for two directory runs (simplifies frame reasoning).
pub open spec fn dir_runs_disjoint_from_tail(runs: Seq<DirRun>, target_start: int) -> bool {
    forall|r: int| 0 <= r < runs.len() ==> dir_run_within(#[trigger] runs[r], target_start)
}

/// Exclusive end byte of a non-empty `DirRun`, or `run.offset` when empty.
pub open spec fn dir_run_end(run: DirRun) -> int {
    if run.count == 0 {
        run.offset as int
    } else {
        run.offset as int + (run.count as int - 1) * run.stride as int + 4
    }
}

#[inline(always)]
fn check_dir_run(bytes: &[u8], run: DirRun, delta: i64, limit: u32) -> (result: Result<u32>)
    requires
        limit as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
    ensures
        match result {
            Ok(end) => dir_run_within(run, limit as int)
                && end as int == dir_run_end(run)
                && (run.count > 0 ==> run.offset < end && end <= limit)
                && (delta != 0 ==> dir_run_admissible(bytes@, run, delta as int)),
            Err(_) => true,
        },
    no_unwind
{
    if run.stride < 4 {
        return Err(Error::new(ErrorKind::InvalidSchema, run.offset));
    }
    if run.count == 0 {
        return Ok(run.offset);
    }
    let span_count = run.count - 1;
    let span_bytes = match (span_count as u64).checked_mul(run.stride as u64) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
    };
    let last_start = match (run.offset as u64).checked_add(span_bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
    };
    let last_end = match last_start.checked_add(4) {
        Some(v) if v <= u32::MAX as u64 => v as u32,
        _ => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
    };
    if last_end > limit {
        return Err(Error::new(ErrorKind::InvalidBoundary, run.offset));
    }
    if delta == 0 {
        return Ok(last_end);
    }
    if delta < -(u32::MAX as i64) || delta > u32::MAX as i64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset));
    }
    let mut i = 0u32;
    let mut prev = 0u32;
    while i < run.count
        invariant
            i <= run.count,
            delta != 0,
            -(u32::MAX as int) <= delta <= u32::MAX,
            dir_run_within(run, limit as int),
            limit as usize <= bytes.len(),
            bytes.len() <= u32::MAX,
            i > 0 ==> prev == le_word(bytes@, run.offset as int + (i as int - 1) * run.stride as int),
            forall|j: int| 0 <= j < i ==> {
                let w = #[trigger] le_word(bytes@, run.offset as int + j * run.stride as int);
                w <= run.payload_len && 0 <= w + delta <= u32::MAX
            },
            run.check_monotone ==> forall|j: int| 1 <= j < i ==> {
                let p = le_word(bytes@, run.offset as int + (j - 1) * run.stride as int);
                let c = #[trigger] le_word(bytes@, run.offset as int + j * run.stride as int);
                p <= c
            },
        decreases run.count - i,
    {
        proof {
            assert(run.offset as int + (i as int) * (run.stride as int) + 4 <= limit as int
                && (i as int) * (run.stride as int) <= (run.count as int - 1) * (run.stride as int)
                && (i as int) * (run.stride as int) >= 0) by(nonlinear_arith)
                requires
                    i < run.count,
                    run.stride >= 4,
                    run.offset as int + (run.count as int - 1) * run.stride as int + 4 <= limit as int;
        }
        let at_u64 = run.offset as u64 + (i as u64) * (run.stride as u64);
        let at = at_u64 as u32;
        let old = directory_word(bytes, at as usize);
        if old > run.payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, at));
        }
        if run.check_monotone && i > 0 && old < prev {
            return Err(Error::new(ErrorKind::InvalidBoundary, at));
        }
        let shifted = (old as i64) + delta;
        if shifted < 0 || shifted > u32::MAX as i64 {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, at));
        }
        prev = old;
        i += 1;
    }
    Ok(last_end)
}

#[inline(always)]
fn check_non_overlapping_runs(
    bytes: &[u8],
    runs: &[DirRun],
    delta: i64,
    limit: u32,
    count_patch: Option<CountPatch>,
) -> (result: Result<()>)
    requires
        limit as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
        match count_patch {
            Some(cp) => cp.offset as int + 4 <= limit,
            None => true,
        },
    ensures
        result.is_ok() ==> forall|k: int| 0 <= k < runs.len() ==>
            dir_run_within(#[trigger] runs@[k], limit as int)
            && (delta != 0 ==> dir_run_admissible(bytes@, runs@[k], delta as int)),
    no_unwind
{
    let mut r = 0usize;
    let mut prev_end = 0u32;
    while r < runs.len()
        invariant
            r <= runs.len(),
            limit as usize <= bytes.len(),
            bytes.len() <= u32::MAX,
            match count_patch {
                Some(cp) => cp.offset as int + 4 <= limit,
                None => true,
            },
            forall|k: int| 0 <= k < r ==>
                dir_run_within(#[trigger] runs@[k], limit as int)
                && (delta != 0 ==> dir_run_admissible(bytes@, runs@[k], delta as int)),
        decreases runs.len() - r,
    {
        let run = runs[r];
        let run_end = match check_dir_run(bytes, run, delta, limit) {
            Ok(end) => end,
            Err(e) => return Err(e),
        };
        if run.count > 0 {
            if run.offset < prev_end {
                return Err(Error::new(ErrorKind::InvalidBoundary, run.offset));
            }
            if let Some(cp) = count_patch {
                if cp.offset < run_end && cp.offset + 4 > run.offset {
                    return Err(Error::new(ErrorKind::InvalidBoundary, cp.offset));
                }
            }
            prev_end = run_end;
        }
        r += 1;
    }
    Ok(())
}

/// Validates ancestor directory runs (bounds, non-overlap, count-patch disjointness,
/// monotonicity and `delta` arithmetic) without mutating `bytes`.
///
/// Used by multi-step compaction paths (`remove_sorted`) to guarantee Theorem A
/// (zero writes on `Err`) using the exact same verified check as `splice_region`.
#[inline]
pub fn preflight_dir_runs(
    bytes: &[u8],
    runs: &[DirRun],
    delta: i64,
    limit: u32,
    count_patch: Option<CountPatch>,
) -> (result: Result<()>)
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if (limit as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::InvalidBoundary, limit));
    }
    if let Some(cp) = count_patch {
        if (cp.offset as u64) + 4 > (limit as u64) {
            return Err(Error::new(ErrorKind::InvalidBoundary, cp.offset));
        }
    }
    check_non_overlapping_runs(bytes, runs, delta, limit, count_patch)
}

#[inline(always)]
fn patch_run_words(bytes: &mut [u8], run: DirRun, delta: i64, _limit: u32)
    requires
        _limit as usize <= old(bytes).len(),
        old(bytes).len() <= u32::MAX,
        dir_run_within(run, _limit as int),
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| _limit as int <= p < old(bytes).len() ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    if delta == 0 || run.count == 0 {
        return;
    }
    let ghost before = bytes@;
    let mut idx = 0u32;
    while idx < run.count
        invariant
            idx <= run.count,
            bytes.len() == before.len(),
            bytes.len() <= u32::MAX,
            _limit as usize <= bytes.len(),
            dir_run_within(run, _limit as int),
            forall|p: int| _limit as int <= p < before.len() ==> #[trigger] bytes@[p] == before[p],
        decreases run.count - idx,
    {
        proof {
            assert(run.offset as int + (idx as int) * (run.stride as int) + 4 <= _limit as int
                && (idx as int) * (run.stride as int) <= (run.count as int - 1) * (run.stride as int)
                && (idx as int) * (run.stride as int) >= 0) by(nonlinear_arith)
                requires
                    idx < run.count,
                    run.stride >= 4,
                    run.offset as int + (run.count as int - 1) * run.stride as int + 4 <= _limit as int;
        }
        let at = (run.offset as u64 + (idx as u64) * (run.stride as u64)) as usize;
        let cur = directory_word(bytes, at);
        let next_w = ((cur as i64).wrapping_add(delta) & 0xFFFF_FFFF) as u32;
        write_directory_word(bytes, at, next_w);
        idx += 1;
    }
}

#[inline(always)]
fn patch_runs_prefix(bytes: &mut [u8], runs: &[DirRun], delta: i64, limit: u32)
    requires
        limit as usize <= old(bytes).len(),
        old(bytes).len() <= u32::MAX,
        forall|j: int| 0 <= j < runs.len() ==> dir_run_within(#[trigger] runs@[j], limit as int),
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| limit as int <= p < old(bytes).len() ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let ghost before = bytes@;
    let mut k = 0usize;
    while k < runs.len()
        invariant
            k <= runs.len(),
            bytes.len() == before.len(),
            bytes.len() <= u32::MAX,
            limit as usize <= bytes.len(),
            forall|j: int| k <= j < runs.len() ==> dir_run_within(#[trigger] runs@[j], limit as int),
            forall|p: int| limit as int <= p < before.len() ==> #[trigger] bytes@[p] == before[p],
        decreases runs.len() - k,
    {
        patch_run_words(bytes, runs[k], delta, limit);
        k += 1;
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn move_two_regions(
    var: &mut [u8],
    dir_end: u32,
    val_start: u32,
    val_end: u32,
    old_var_used: u32,
    dir_repl_end: u32,
    val_repl_end: u32,
    _new_var_used: u32,
)
    requires
        old(var).len() <= u32::MAX,
        dir_end <= val_start <= val_end <= old_var_used <= old(var).len(),
        dir_repl_end + (val_start - dir_end) <= val_repl_end,
        val_repl_end + (old_var_used - val_end) == _new_var_used <= old(var).len(),
    ensures
        final(var).len() == old(var).len(),
        final(var)@.subrange(val_repl_end as int, _new_var_used as int)
            == old(var)@.subrange(val_end as int, old_var_used as int),
        forall|p: int| 0 <= p < old(var).len() && p >= old_var_used && p >= _new_var_used
            ==> #[trigger] final(var)@[p] == old(var)@[p],
    no_unwind
{
    let ghost before = var@;
    let mid_len = val_start - dir_end;
    let tail_len = old_var_used - val_end;
    if val_repl_end >= val_end {
        if tail_len > 0 && val_repl_end != val_end {
            let _ = move_bytes(var, Span { start: val_end, end: old_var_used }, val_repl_end);
        }
        let ghost after_tail = var@;
        if mid_len > 0 && dir_repl_end != dir_end {
            let _ = move_bytes(var, Span { start: dir_end, end: val_start }, dir_repl_end);
        }
        proof {
            assert(var@.subrange(val_repl_end as int, _new_var_used as int)
                =~= before.subrange(val_end as int, old_var_used as int)) by {
                assert forall|i: int| 0 <= i < tail_len implies
                    #[trigger] var@[val_repl_end as int + i] == before[val_end as int + i]
                by {
                    assert(var@[val_repl_end as int + i] == after_tail[val_repl_end as int + i]);
                }
            }
            assert forall|p: int| 0 <= p < before.len() && p >= old_var_used && p >= _new_var_used
                implies #[trigger] var@[p] == before[p]
            by {
                assert(var@[p] == after_tail[p]);
            }
        }
    } else {
        if mid_len > 0 && dir_repl_end != dir_end {
            let _ = move_bytes(var, Span { start: dir_end, end: val_start }, dir_repl_end);
        }
        let ghost after_mid = var@;
        if tail_len > 0 && val_repl_end != val_end {
            let _ = move_bytes(var, Span { start: val_end, end: old_var_used }, val_repl_end);
        }
        proof {
            assert(var@.subrange(val_repl_end as int, _new_var_used as int)
                =~= before.subrange(val_end as int, old_var_used as int)) by {
                assert forall|i: int| 0 <= i < tail_len implies
                    #[trigger] var@[val_repl_end as int + i] == before[val_end as int + i]
                by {
                    assert(after_mid[val_end as int + i] == before[val_end as int + i]);
                }
            }
            assert forall|p: int| 0 <= p < before.len() && p >= old_var_used && p >= _new_var_used
                implies #[trigger] var@[p] == before[p]
            by {
                assert(after_mid[p] == before[p]);
            }
        }
    }
}

/// Reserves a replacement slot `[target.start .. target.start + repl_len]` inside `var`,
/// shifting the suffix `[target.end .. old_var_used]`, updating optional `count_patch` and
/// non-overlapping ancestor `runs`, and publishing `*used_len`.
///
/// The caller writes `repl_len` valid encoded bytes into the returned `Span` immediately.
/// Any `Err` preserves `*used_len` and every byte of `var` (Theorem A).
#[inline(never)]
pub fn splice_reserve(
    used_len: &mut u32,
    fixed_base: u32,
    var: &mut [u8],
    target: Span,
    repl_len: u32,
    count_patch: Option<CountPatch>,
    runs: &[DirRun],
) -> (result: Result<Span>)
    ensures
        final(var).len() == old(var).len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len) && final(var)@ == old(var)@,
            Ok(slot) => {
                let old_var_used = *old(used_len) as int - fixed_base as int;
                let new_var_used = *final(used_len) as int - fixed_base as int;
                let repl_end = target.start as int + repl_len as int;
                let suffix_len = old_var_used - target.end as int;
                &&& slot == (Span { start: target.start, end: repl_end as u32 })
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= *final(used_len)
                &&& target.start <= target.end <= old_var_used <= old(var).len()
                &&& repl_end <= new_var_used <= old(var).len()
                &&& new_var_used == old_var_used - (target.end as int - target.start as int) + repl_len as int
                &&& final(var)@.subrange(repl_end, repl_end + suffix_len)
                        == old(var)@.subrange(target.end as int, old_var_used)
                &&& forall|p: int| 0 <= p < old(var).len()
                        && p >= old_var_used && p >= new_var_used
                        ==> #[trigger] final(var)@[p] == old(var)@[p]
            },
        },
    no_unwind
{
    // ---- Phase 1: Read-only admission & validation (ZERO writes) ----
    if var.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }
    let old_used = *used_len;
    if old_used < fixed_base {
        return Err(Error::new(ErrorKind::UsedLength, 0));
    }
    let old_var_used = old_used - fixed_base;
    if old_var_used as usize > var.len() {
        return Err(Error::new(ErrorKind::UsedLength, old_var_used));
    }
    if target.start > target.end {
        return Err(Error::new(ErrorKind::InvalidBoundary, target.start));
    }
    if target.end > old_var_used {
        return Err(Error::new(ErrorKind::Truncated, target.start));
    }
    let old_slot_len = target.end - target.start;
    let delta: i64 = (repl_len as i64) - (old_slot_len as i64);
    let new_var_used_i64: i64 = (old_var_used as i64) + delta;
    if new_var_used_i64 < 0 || new_var_used_i64 > u32::MAX as i64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, target.start));
    }
    let new_var_used = new_var_used_i64 as u32;
    let new_used = match fixed_base.checked_add(new_var_used) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, target.start)),
    };
    if new_var_used as usize > var.len() {
        return Err(Error::new(ErrorKind::Capacity, new_used));
    }
    if let Some(cp) = count_patch {
        match cp.offset.checked_add(4) {
            Some(end) if end <= target.start => {},
            Some(_) => return Err(Error::new(ErrorKind::InvalidBoundary, cp.offset)),
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, cp.offset)),
        }
    }
    if let Err(e) = check_non_overlapping_runs(var, runs, delta, target.start, count_patch) {
        return Err(e);
    }

    // ---- Phase 2: Infallible destructive execution (`no_unwind`) ----
    let ghost before = var@;
    let repl_end = target.start + repl_len;
    let suffix_len = old_var_used - target.end;
    if suffix_len > 0 && repl_end != target.end {
        let _ = move_bytes(var, Span { start: target.end, end: old_var_used }, repl_end);
    }
    let ghost after_move = var@;
    proof {
        assert(var@.subrange(repl_end as int, repl_end as int + suffix_len as int)
            =~= before.subrange(target.end as int, old_var_used as int)) by {
            assert forall|i: int| 0 <= i < suffix_len implies
                #[trigger] var@[repl_end as int + i] == before[target.end as int + i]
            by {
                if suffix_len > 0 && repl_end != target.end {
                    assert(after_move[repl_end as int + i] == before[target.end as int + i]);
                } else {
                    assert(repl_end == target.end);
                    assert(after_move[repl_end as int + i] == before[target.end as int + i]);
                }
            }
        }
        assert forall|p: int| 0 <= p < before.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == before[p]
        by {
            assert(after_move[p] == before[p]);
        }
    }

    // Apply count patch & ancestor directory runs (all strictly `< target.start`).
    let ghost pre_patch = var@;
    patch_runs_prefix(var, runs, delta, target.start);
    if let Some(cp) = count_patch {
        let _ = write_u32(var, cp.offset, cp.new_count);
    }
    proof {
        assert(var@.subrange(repl_end as int, repl_end as int + suffix_len as int)
            =~= pre_patch.subrange(repl_end as int, repl_end as int + suffix_len as int));
        assert forall|p: int| 0 <= p < before.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == before[p]
        by {
            assert(var@[p] == pre_patch[p]);
        }
    }

    *used_len = new_used;
    Ok(Span { start: target.start, end: repl_end })
}

/// Atomically splices `replacement` over `target` inside the variable payload slice `var`,
/// shifting the suffix `[target.end .. old_var_used]`, updating optional `count_patch` and
/// ancestor `runs`, and publishing `*used_len`.
///
/// - **Theorem A (`no_unwind` + zero writes on `Err`):** Any error preserves `*used_len`
///   and every byte of `var`.
/// - **Theorem B (exact replacement, shifted suffix & upper frame):** On `Ok`, the
///   replacement occupies `[target.start .. target.start + replacement.len()]`, the suffix
///   shifts by `delta`, all bytes at or above `max(old_var_used, new_var_used)` are unchanged,
///   and `*used_len` equals `fixed_base + new_var_used`.
#[inline(never)]
pub fn splice_region(
    used_len: &mut u32,
    fixed_base: u32,
    var: &mut [u8],
    target: Span,
    replacement: &[u8],
    count_patch: Option<CountPatch>,
    runs: &[DirRun],
) -> (result: Result<u32>)
    ensures
        final(var).len() == old(var).len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len) && final(var)@ == old(var)@,
            Ok(new_used) => {
                let old_var_used = *old(used_len) as int - fixed_base as int;
                let new_var_used = new_used as int - fixed_base as int;
                let repl_end = target.start as int + replacement@.len();
                let suffix_len = old_var_used - target.end as int;
                &&& *final(used_len) == new_used
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= new_used
                &&& target.start <= target.end <= old_var_used <= old(var).len()
                &&& new_var_used <= old(var).len()
                &&& new_var_used == old_var_used - (target.end as int - target.start as int) + replacement@.len()
                &&& final(var)@.subrange(target.start as int, repl_end) == replacement@
                &&& final(var)@.subrange(repl_end, repl_end + suffix_len)
                        == old(var)@.subrange(target.end as int, old_var_used)
                &&& forall|p: int| 0 <= p < old(var).len()
                        && p >= old_var_used && p >= new_var_used
                        ==> #[trigger] final(var)@[p] == old(var)@[p]
            },
        },
    no_unwind
{
    if replacement.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, target.start));
    }
    let repl_len = replacement.len() as u32;
    let slot = match splice_reserve(used_len, fixed_base, var, target, repl_len, count_patch, runs) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let ghost after_reserve = var@;
    if repl_len > 0 {
        let (_, tail) = var.split_at_mut(slot.start as usize);
        let (dst, _) = tail.split_at_mut(repl_len as usize);
        encode_bytes(replacement, dst);
    }
    proof {
        let old_var_used = *old(used_len) as int - fixed_base as int;
        let new_var_used = *used_len as int - fixed_base as int;
        let suffix_len = old_var_used - target.end as int;
        assert(var@.subrange(slot.start as int, slot.end as int) =~= replacement@);
        assert(var@.subrange(slot.end as int, slot.end as int + suffix_len)
            =~= after_reserve.subrange(slot.end as int, slot.end as int + suffix_len));
        assert forall|p: int| 0 <= p < var.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
    }
    Ok(*used_len)
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn patch_shifted_self_run(
    var: &mut [u8],
    _dir_start: u32,
    dir_repl_end: u32,
    val_dst: u32,
    _val_repl_end: u32,
    _old_var_used: u32,
    _new_var_used: u32,
    shifted_offset: u32,
    sr: DirRun,
    val_delta: i64,
)
    requires
        old(var).len() <= u32::MAX,
        _dir_start <= dir_repl_end <= shifted_offset <= val_dst <= _val_repl_end <= _new_var_used <= old(var).len(),
        dir_run_within(
            DirRun {
                offset: shifted_offset,
                count: sr.count,
                stride: sr.stride,
                payload_len: sr.payload_len,
                check_monotone: sr.check_monotone,
            },
            val_dst as int,
        ),
    ensures
        final(var).len() == old(var).len(),
        final(var)@.subrange(_dir_start as int, dir_repl_end as int)
            == old(var)@.subrange(_dir_start as int, dir_repl_end as int),
        final(var)@.subrange(val_dst as int, _val_repl_end as int)
            == old(var)@.subrange(val_dst as int, _val_repl_end as int),
        final(var)@.subrange(_val_repl_end as int, _new_var_used as int)
            == old(var)@.subrange(_val_repl_end as int, _new_var_used as int),
        forall|p: int| 0 <= p < old(var).len() && p >= _old_var_used && p >= _new_var_used
            ==> #[trigger] final(var)@[p] == old(var)@[p],
    no_unwind
{
    if val_delta == 0 || sr.count == 0 {
        return;
    }
    let ghost before = var@;
    let (_, mid_and_rest) = var.split_at_mut(dir_repl_end as usize);
    let rel_run = DirRun {
        offset: shifted_offset - dir_repl_end,
        count: sr.count,
        stride: sr.stride,
        payload_len: sr.payload_len,
        check_monotone: sr.check_monotone,
    };
    patch_run_words(mid_and_rest, rel_run, val_delta, val_dst - dir_repl_end);
    proof {
        assert(var@.subrange(_dir_start as int, dir_repl_end as int)
            =~= before.subrange(_dir_start as int, dir_repl_end as int));
        assert(var@.subrange(val_dst as int, _val_repl_end as int)
            =~= before.subrange(val_dst as int, _val_repl_end as int));
        assert(var@.subrange(_val_repl_end as int, _new_var_used as int)
            =~= before.subrange(_val_repl_end as int, _new_var_used as int));
    }
}

/// Atomically splices `dir_repl` over `dir_target` AND reserves a `val_repl_len`-byte
/// value slot at the shifted `val_target` position in one `no_unwind` pass.
///
/// The caller writes `val_repl_len` valid encoded bytes into the returned `Span` immediately.
/// Any `Err` preserves `*used_len` and every byte of `var` (Theorem A).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn splice_indexed_reserve(
    used_len: &mut u32,
    fixed_base: u32,
    var: &mut [u8],
    dir_target: Span,
    dir_repl: &[u8],
    val_target: Span,
    val_repl_len: u32,
    count_patch: Option<CountPatch>,
    ancestor_runs: &[DirRun],
    self_dir_run: Option<DirRun>,
) -> (result: Result<Span>)
    ensures
        final(var).len() == old(var).len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len) && final(var)@ == old(var)@,
            Ok(val_slot) => {
                let old_var_used = *old(used_len) as int - fixed_base as int;
                let new_var_used = *final(used_len) as int - fixed_base as int;
                let dir_repl_end = dir_target.start as int + dir_repl@.len();
                let mid_len = val_target.start as int - dir_target.end as int;
                let val_dst = dir_repl_end + mid_len;
                let val_repl_end = val_dst + val_repl_len as int;
                let tail_len = old_var_used - val_target.end as int;
                &&& val_slot == (Span { start: val_dst as u32, end: val_repl_end as u32 })
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= *final(used_len)
                &&& dir_target.start <= dir_target.end <= val_target.start <= val_target.end <= old_var_used <= old(var).len()
                &&& val_repl_end <= new_var_used <= old(var).len()
                &&& new_var_used == val_repl_end + tail_len
                &&& final(var)@.subrange(dir_target.start as int, dir_repl_end) == dir_repl@
                &&& final(var)@.subrange(val_repl_end, val_repl_end + tail_len)
                        == old(var)@.subrange(val_target.end as int, old_var_used)
                &&& forall|p: int| 0 <= p < old(var).len()
                        && p >= old_var_used && p >= new_var_used
                        ==> #[trigger] final(var)@[p] == old(var)@[p]
            },
        },
    no_unwind
{
    // ---- Phase 1: Read-only admission & validation (ZERO writes) ----
    if var.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 0));
    }
    let old_used = *used_len;
    if old_used < fixed_base {
        return Err(Error::new(ErrorKind::UsedLength, 0));
    }
    let old_var_used = old_used - fixed_base;
    if old_var_used as usize > var.len() {
        return Err(Error::new(ErrorKind::UsedLength, old_var_used));
    }
    if dir_target.start > dir_target.end {
        return Err(Error::new(ErrorKind::InvalidBoundary, dir_target.start));
    }
    if dir_target.end > val_target.start {
        return Err(Error::new(ErrorKind::InvalidBoundary, val_target.start));
    }
    if val_target.start > val_target.end {
        return Err(Error::new(ErrorKind::InvalidBoundary, val_target.start));
    }
    if val_target.end > old_var_used {
        return Err(Error::new(ErrorKind::Truncated, val_target.start));
    }
    if dir_repl.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, dir_target.start));
    }
    let dir_repl_len = dir_repl.len() as u32;
    let dir_delta: i64 = (dir_repl_len as i64) - ((dir_target.end - dir_target.start) as i64);
    let val_delta: i64 = (val_repl_len as i64) - ((val_target.end - val_target.start) as i64);
    let total_delta: i64 = dir_delta + val_delta;
    let new_var_used_i64: i64 = (old_var_used as i64) + total_delta;
    if new_var_used_i64 < 0 || new_var_used_i64 > u32::MAX as i64 {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, dir_target.start));
    }
    let new_var_used = new_var_used_i64 as u32;
    let new_used = match fixed_base.checked_add(new_var_used) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, dir_target.start)),
    };
    if new_var_used as usize > var.len() {
        return Err(Error::new(ErrorKind::Capacity, new_used));
    }
    if let Some(cp) = count_patch {
        match cp.offset.checked_add(4) {
            Some(end) if end <= dir_target.start => {},
            Some(_) => return Err(Error::new(ErrorKind::InvalidBoundary, cp.offset)),
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, cp.offset)),
        }
    }
    if let Err(e) = check_non_overlapping_runs(
        var,
        ancestor_runs,
        total_delta,
        dir_target.start,
        count_patch,
    ) {
        return Err(e);
    }
    if let Some(sr) = self_dir_run {
        if sr.offset < dir_target.end || sr.offset > val_target.start {
            return Err(Error::new(ErrorKind::InvalidBoundary, sr.offset));
        }
        if let Err(e) = check_dir_run(var, sr, val_delta, val_target.start) {
            return Err(e);
        }
    }

    // ---- Phase 2: Infallible destructive execution (`no_unwind`) ----
    let dir_repl_end = dir_target.start + dir_repl_len;
    let mid_len = val_target.start - dir_target.end;
    let val_dst = dir_repl_end + mid_len;
    let val_repl_end = val_dst + val_repl_len;

    move_two_regions(
        var,
        dir_target.end,
        val_target.start,
        val_target.end,
        old_var_used,
        dir_repl_end,
        val_repl_end,
        new_var_used,
    );
    let ghost after_moves = var@;
    if dir_repl_len > 0 {
        let (_, tail) = var.split_at_mut(dir_target.start as usize);
        let (slot, _) = tail.split_at_mut(dir_repl_len as usize);
        encode_bytes(dir_repl, slot);
    }
    proof {
        assert(var@.subrange(dir_target.start as int, dir_repl_end as int) =~= dir_repl@);
        assert(var@.subrange(val_repl_end as int, new_var_used as int)
            =~= after_moves.subrange(val_repl_end as int, new_var_used as int));
        assert forall|p: int| 0 <= p < var.len() && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == after_moves[p]
        by {};
    }

    if let Some(sr) = self_dir_run {
        let shifted_offset = dir_repl_end + (sr.offset - dir_target.end);
        patch_shifted_self_run(
            var,
            dir_target.start,
            dir_repl_end,
            val_dst,
            val_repl_end,
            old_var_used,
            new_var_used,
            shifted_offset,
            sr,
            val_delta,
        );
    }

    // Patch ancestor directory runs & count word (all strictly `< dir_target.start`).
    let ghost pre_anc = var@;
    patch_runs_prefix(var, ancestor_runs, total_delta, dir_target.start);
    if let Some(cp) = count_patch {
        let _ = write_u32(var, cp.offset, cp.new_count);
    }
    proof {
        assert(var@.subrange(dir_target.start as int, dir_repl_end as int)
            =~= pre_anc.subrange(dir_target.start as int, dir_repl_end as int));
        assert(var@.subrange(val_repl_end as int, new_var_used as int)
            =~= pre_anc.subrange(val_repl_end as int, new_var_used as int));
    }

    *used_len = new_used;
    Ok(Span { start: val_dst, end: val_repl_end })
}

/// Atomically splices BOTH a directory slot (`dir_target` -> `dir_repl`) and a payload slot
/// (`val_target` -> `val_repl`, with `dir_target.end <= val_target.start`) in one `no_unwind`
/// pass - covering variable-size `List<Var>::insert/remove` and `Map<K, Var>::insert/remove`.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn splice_indexed(
    used_len: &mut u32,
    fixed_base: u32,
    var: &mut [u8],
    dir_target: Span,
    dir_repl: &[u8],
    val_target: Span,
    val_repl: &[u8],
    count_patch: Option<CountPatch>,
    ancestor_runs: &[DirRun],
    self_dir_run: Option<DirRun>,
) -> (result: Result<u32>)
    ensures
        final(var).len() == old(var).len(),
        match result {
            Err(_) => *final(used_len) == *old(used_len) && final(var)@ == old(var)@,
            Ok(new_used) => {
                let old_var_used = *old(used_len) as int - fixed_base as int;
                let new_var_used = new_used as int - fixed_base as int;
                let dir_repl_end = dir_target.start as int + dir_repl@.len();
                let mid_len = val_target.start as int - dir_target.end as int;
                let val_dst = dir_repl_end + mid_len;
                let val_repl_end = val_dst + val_repl@.len();
                let tail_len = old_var_used - val_target.end as int;
                &&& *final(used_len) == new_used
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= new_used
                &&& dir_target.start <= dir_target.end <= val_target.start <= val_target.end <= old_var_used <= old(var).len()
                &&& new_var_used <= old(var).len()
                &&& new_var_used == val_repl_end + tail_len
                &&& final(var)@.subrange(dir_target.start as int, dir_repl_end) == dir_repl@
                &&& final(var)@.subrange(val_dst, val_repl_end) == val_repl@
                &&& final(var)@.subrange(val_repl_end, val_repl_end + tail_len)
                        == old(var)@.subrange(val_target.end as int, old_var_used)
                &&& forall|p: int| 0 <= p < old(var).len()
                        && p >= old_var_used && p >= new_var_used
                        ==> #[trigger] final(var)@[p] == old(var)@[p]
            },
        },
    no_unwind
{
    if val_repl.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, dir_target.start));
    }
    let val_repl_len = val_repl.len() as u32;
    let val_slot = match splice_indexed_reserve(
        used_len,
        fixed_base,
        var,
        dir_target,
        dir_repl,
        val_target,
        val_repl_len,
        count_patch,
        ancestor_runs,
        self_dir_run,
    ) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let ghost after_reserve = var@;
    if val_repl_len > 0 {
        let (_, tail) = var.split_at_mut(val_slot.start as usize);
        let (dst, _) = tail.split_at_mut(val_repl_len as usize);
        encode_bytes(val_repl, dst);
    }
    proof {
        let old_var_used = *old(used_len) as int - fixed_base as int;
        let new_var_used = *used_len as int - fixed_base as int;
        let dir_repl_end = dir_target.start as int + dir_repl@.len();
        assert(var@.subrange(dir_target.start as int, dir_repl_end)
            =~= after_reserve.subrange(dir_target.start as int, dir_repl_end));
        assert(var@.subrange(val_slot.start as int, val_slot.end as int) =~= val_repl@);
        assert(var@.subrange(val_slot.end as int, new_var_used)
            =~= after_reserve.subrange(val_slot.end as int, new_var_used));
        assert forall|p: int| 0 <= p < var.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
    }
    Ok(*used_len)
}

} // verus!
