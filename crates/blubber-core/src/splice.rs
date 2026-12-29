//! Split-borrow byte splicer for variable-length account regions.
//!
//! Operates directly on the variable region slice (`var: &mut [u8]`) starting at
//! caller-supplied `fixed_base`, updating `*used_len` atomically after all preflight
//! checks succeed:
//! - **Panic-free and zero writes on `Err`:** Every admission, capacity, monotonicity,
//!   and arithmetic check completes before the first byte write. Any `Err` leaves
//!   `*used_len` and `var` byte-for-byte unchanged.
//! - **Exact byte-level frame, word deltas & replacement:** On `Ok`, the replacement
//!   bytes land at `[target.start .. target.start + replacement.len()]`, the suffix
//!   `[target.end .. old_var_used]` shifts by `delta`, every ancestor directory word
//!   shifts by `+delta`, optional `count_patch` writes `new_count`, every byte outside
//!   the edited regions / directory words / count patch (including interleaved map keys
//!   and upper spare bytes) is byte-for-byte unchanged, and `*used_len` publishes the
//!   exact new account length.

// Verus `no_unwind` forbids `?` (`FromResidual` lacks a `no_unwind` vstd spec).
#![allow(clippy::question_mark)]

use crate::chunked_list::NARROW_PAYLOAD_LIMIT;
use crate::encode::encode_bytes;
use crate::moves::move_bytes;
use crate::words::{
    directory_word, read_contained_u16, write_contained_u16, write_directory_word, write_u32,
};
#[cfg(verus_only)]
use crate::words::{le_u16, le_word, u16_subrange, word_subrange};
use crate::{Error, ErrorKind, Result, Span};
use vstd::prelude::*;

verus! {

/// One strided directory run of `u32` (or narrow `u16`) end offsets strictly preceding the edit point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirRun {
    /// Byte offset of the first word relative to `var`.
    pub offset: u32,
    /// Number of words to patch.
    pub count: u32,
    /// Byte stride between consecutive words (`4` for lists/structs, `8` for outer chunk ends,
    /// `key_width + 4` for maps, `2` for narrow `u16` chunk inner ends).
    pub stride: u32,
    /// Current payload length bounding every word in this run before shifting.
    pub payload_len: u32,
    /// Whether this run's words must be monotone non-decreasing (`prev <= old`).
    pub check_monotone: bool,
    /// When `true`, patches 2-byte `u16` LE words (`stride == 2`, post-shift values in `0..=32_767`).
    /// When `false`, patches 4-byte `u32` LE words (`stride >= 4`).
    pub is_u16: bool,
}

impl DirRun {
    /// Constructs a `u32` LE directory run (`is_u16 = false`).
    #[inline(always)]
    pub fn new_u32(
        offset: u32,
        count: u32,
        stride: u32,
        payload_len: u32,
        check_monotone: bool,
    ) -> (res: Self)
        ensures
            res == (DirRun {
                offset,
                count,
                stride,
                payload_len,
                check_monotone,
                is_u16: false,
            }),
        no_unwind
    {
        DirRun {
            offset,
            count,
            stride,
            payload_len,
            check_monotone,
            is_u16: false,
        }
    }

    /// Constructs a narrow `u16` LE directory run (`stride = 2`, `is_u16 = true`).
    #[inline(always)]
    pub fn new_u16(
        offset: u32,
        count: u32,
        payload_len: u32,
        check_monotone: bool,
    ) -> (res: Self)
        ensures
            res == (DirRun {
                offset,
                count,
                stride: 2,
                payload_len,
                check_monotone,
                is_u16: true,
            }),
        no_unwind
    {
        DirRun {
            offset,
            count,
            stride: 2,
            payload_len,
            check_monotone,
            is_u16: true,
        }
    }
}

/// Optional collection count-word update strictly preceding the edit point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountPatch {
    /// Byte offset of the `u32` count word relative to `var`.
    pub offset: u32,
    /// Replacement count value.
    pub new_count: u32,
}

/// Byte width of one directory word in `run` (`2` when `is_u16`, `4` otherwise).
pub open spec fn dir_run_word_width(run: DirRun) -> int {
    if run.is_u16 { 2 } else { 4 }
}

/// Mathematical little-endian value of one directory word in `run` at byte offset `at`.
pub open spec fn dir_run_word(bytes: Seq<u8>, run: DirRun, at: int) -> int {
    if run.is_u16 { le_u16(bytes, at) } else { le_word(bytes, at) }
}

/// Every word in `run` lies within `[0, limit)` without wire overflow.
pub open spec fn dir_run_within(run: DirRun, limit: int) -> bool {
    let w = dir_run_word_width(run);
    &&& (if run.is_u16 { run.stride == 2 } else { run.stride >= 4 })
    &&& if run.count == 0 {
            true
        } else {
            let last = run.offset as int + (run.count as int - 1) * run.stride as int;
            &&& last + w <= limit
            &&& last + w <= u32::MAX
        }
}

/// Every word in `run` fits `payload_len`, is monotone when requested, and survives `+ delta`.
pub open spec fn dir_run_admissible(bytes: Seq<u8>, run: DirRun, delta: int) -> bool {
    if run.is_u16 {
        &&& forall|i: int| 0 <= i < run.count ==> {
                let w = #[trigger] le_u16(bytes, run.offset as int + i * run.stride as int);
                &&& w <= run.payload_len
                &&& 0 <= w + delta <= NARROW_PAYLOAD_LIMIT as int
            }
        &&& (run.check_monotone ==> forall|i: int| 1 <= i < run.count ==> {
                let prev = le_u16(bytes, run.offset as int + (i - 1) * run.stride as int);
                let curr = #[trigger] le_u16(bytes, run.offset as int + i * run.stride as int);
                prev <= curr
            })
    } else {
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
}

/// Non-overlapping check for directory runs strictly before `target_start`.
pub open spec fn dir_runs_disjoint_from_tail(runs: Seq<DirRun>, target_start: int) -> bool {
    forall|r: int| 0 <= r < runs.len() ==> dir_run_within(#[trigger] runs[r], target_start)
}

/// Exclusive end byte of a non-empty `DirRun`, or `run.offset` when empty.
pub open spec fn dir_run_end(run: DirRun) -> int {
    if run.count == 0 {
        run.offset as int
    } else {
        run.offset as int + (run.count as int - 1) * run.stride as int + dir_run_word_width(run)
    }
}

/// Whether byte offset `p` belongs to one of the words updated by `run`.
pub open spec fn in_dir_run(p: int, run: DirRun) -> bool {
    &&& run.count > 0
    &&& (if run.is_u16 { run.stride == 2 } else { run.stride >= 4 })
    &&& run.offset as int <= p
    &&& p < dir_run_end(run)
    &&& (p - run.offset as int) % (run.stride as int) < dir_run_word_width(run)
}

/// Whether byte offset `p` belongs to any 4-byte `u32` word updated by `runs`.
pub open spec fn in_runs(p: int, runs: Seq<DirRun>) -> bool {
    exists|r: int| 0 <= r < runs.len() && #[trigger] in_dir_run(p, runs[r])
}

/// Whether byte offset `p` belongs to the 4-byte count word updated by `cp`.
pub open spec fn in_count_patch(p: int, cp: Option<CountPatch>) -> bool {
    match cp {
        Some(c) => c.offset as int <= p && p < c.offset as int + 4,
        None => false,
    }
}

/// Every run in `runs` lies within `[0, limit)` and non-empty runs are strictly ordered and disjoint.
pub open spec fn dir_runs_non_overlapping(runs: Seq<DirRun>, limit: int) -> bool {
    &&& forall|r: int| 0 <= r < runs.len() ==> dir_run_within(#[trigger] runs[r], limit)
    &&& forall|r1: int, r2: int|
            0 <= r1 < r2 < runs.len()
            && (#[trigger] runs[r1]).count > 0
            && (#[trigger] runs[r2]).count > 0
            ==> dir_run_end(runs[r1]) <= runs[r2].offset as int
}

/// Every non-empty run in `runs` is byte-disjoint from the optional `count_patch` word.
pub open spec fn dir_runs_disjoint_from_count(runs: Seq<DirRun>, cp: Option<CountPatch>) -> bool {
    match cp {
        None => true,
        Some(c) => forall|r: int| 0 <= r < runs.len() && (#[trigger] runs[r]).count > 0
            ==> dir_run_end(runs[r]) <= c.offset as int
                || c.offset as int + 4 <= runs[r].offset as int,
    }
}

/// Translates a `self_dir_run` from its pre-splice offset inside `[dir_target.end, val_target.start]`
/// to its post-splice offset inside `[dir_repl_end, val_dst]`.
pub open spec fn shifted_dir_run(sr: DirRun, dir_target_end: u32, dir_repl_end: u32) -> DirRun {
    DirRun {
        offset: (dir_repl_end as int + (sr.offset as int - dir_target_end as int)) as u32,
        count: sr.count,
        stride: sr.stride,
        payload_len: sr.payload_len,
        check_monotone: sr.check_monotone,
        is_u16: sr.is_u16,
    }
}

/// Complete byte-level postcondition guaranteed by [`splice_region`] on `Ok`.
pub open spec fn splice_region_post(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    target: Span,
    replacement: Seq<u8>,
    count_patch: Option<CountPatch>,
    runs: Seq<DirRun>,
) -> bool {
    let repl_end = target.start as int + replacement.len();
    let suffix_len = old_var_used - target.end as int;
    let delta = replacement.len() - (target.end as int - target.start as int);
    &&& after.len() == before.len()
    &&& 0 <= target.start <= target.end <= old_var_used <= before.len()
    &&& repl_end <= new_var_used <= before.len()
    &&& new_var_used == old_var_used + delta
    &&& after.subrange(target.start as int, repl_end) == replacement
    &&& after.subrange(repl_end, repl_end + suffix_len)
            == before.subrange(target.end as int, old_var_used)
    &&& forall|p: int| 0 <= p < before.len()
            && p >= old_var_used && p >= new_var_used
            ==> #[trigger] after[p] == before[p]
    &&& forall|p: int| 0 <= p < target.start as int
            && !in_runs(p, runs) && !in_count_patch(p, count_patch)
            ==> #[trigger] after[p] == before[p]
    &&& dir_runs_non_overlapping(runs, target.start as int)
    &&& dir_runs_disjoint_from_count(runs, count_patch)
    &&& forall|r: int, j: int|
            0 <= r < runs.len() && !runs[r].is_u16 && 0 <= j < runs[r].count ==>
                #[trigger] le_word(after, runs[r].offset as int + j * runs[r].stride as int)
                    == le_word(before, runs[r].offset as int + j * runs[r].stride as int) + delta
    &&& forall|r: int, j: int|
            0 <= r < runs.len() && runs[r].is_u16 && 0 <= j < runs[r].count ==>
                #[trigger] le_u16(after, runs[r].offset as int + j * runs[r].stride as int)
                    == le_u16(before, runs[r].offset as int + j * runs[r].stride as int) + delta
    &&& match count_patch {
            Some(cp) => cp.offset as int + 4 <= target.start as int
                && le_word(after, cp.offset as int) == cp.new_count as int,
            None => true,
        }
}

/// Complete byte-level postcondition guaranteed by [`splice_indexed`] on `Ok`.
pub open spec fn splice_indexed_post(
    before: Seq<u8>,
    after: Seq<u8>,
    old_var_used: int,
    new_var_used: int,
    dir_target: Span,
    dir_repl: Seq<u8>,
    val_target: Span,
    val_repl: Seq<u8>,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
) -> bool {
    let dir_repl_end = dir_target.start as int + dir_repl.len();
    let mid_len = val_target.start as int - dir_target.end as int;
    let val_dst = dir_repl_end + mid_len;
    let val_repl_end = val_dst + val_repl.len();
    let tail_len = old_var_used - val_target.end as int;
    let dir_delta = dir_repl.len() - (dir_target.end as int - dir_target.start as int);
    let val_delta = val_repl.len() - (val_target.end as int - val_target.start as int);
    let total_delta = dir_delta + val_delta;
    &&& after.len() == before.len()
    &&& 0 <= dir_target.start <= dir_target.end <= val_target.start <= val_target.end <= old_var_used <= before.len()
    &&& val_repl_end <= new_var_used <= before.len()
    &&& new_var_used == val_repl_end + tail_len
    &&& new_var_used == old_var_used + total_delta
    &&& after.subrange(dir_target.start as int, dir_repl_end) == dir_repl
    &&& after.subrange(val_dst, val_repl_end) == val_repl
    &&& after.subrange(val_repl_end, val_repl_end + tail_len)
            == before.subrange(val_target.end as int, old_var_used)
    &&& forall|p: int| 0 <= p < before.len()
            && p >= old_var_used && p >= new_var_used
            ==> #[trigger] after[p] == before[p]
    &&& forall|p: int| 0 <= p < dir_target.start as int
            && !in_runs(p, ancestor_runs) && !in_count_patch(p, count_patch)
            ==> #[trigger] after[p] == before[p]
    &&& dir_runs_non_overlapping(ancestor_runs, dir_target.start as int)
    &&& dir_runs_disjoint_from_count(ancestor_runs, count_patch)
    &&& forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && !ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_word(
                    after,
                    ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int,
                ) == le_word(
                    before,
                    ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int,
                ) + total_delta
    &&& forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_u16(
                    after,
                    ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int,
                ) == le_u16(
                    before,
                    ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int,
                ) + total_delta
    &&& match count_patch {
            Some(cp) => cp.offset as int + 4 <= dir_target.start as int
                && le_word(after, cp.offset as int) == cp.new_count as int,
            None => true,
        }
    &&& match self_dir_run {
            None => after.subrange(dir_repl_end, val_dst)
                == before.subrange(dir_target.end as int, val_target.start as int),
            Some(sr) => {
                let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
                &&& dir_target.end <= sr.offset <= val_target.start
                &&& dir_run_within(sr, val_target.start as int)
                &&& forall|p: int| dir_repl_end <= p < val_dst && !in_dir_run(p, shifted)
                        ==> #[trigger] after[p] == before[dir_target.end as int + (p - dir_repl_end)]
                &&& (!sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_word(after, shifted.offset as int + j * sr.stride as int)
                            == le_word(before, sr.offset as int + j * sr.stride as int) + val_delta)
                &&& (sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_u16(after, shifted.offset as int + j * sr.stride as int)
                            == le_u16(before, sr.offset as int + j * sr.stride as int) + val_delta)
            },
        }
}

/// Proves that equal 4-byte slices decode to equal `le_word` values without unfolding `le_word`.
proof fn lemma_le_word_bytes_eq(a: Seq<u8>, b: Seq<u8>, at: int)
    requires
        0 <= at,
        at + 4 <= a.len(),
        at + 4 <= b.len(),
        a[at] == b[at],
        a[at + 1] == b[at + 1],
        a[at + 2] == b[at + 2],
        a[at + 3] == b[at + 3],
    ensures
        le_word(a, at) == le_word(b, at),
{
}

/// Proves that equal 2-byte slices decode to equal `le_u16` values without unfolding `le_u16`.
proof fn lemma_le_u16_bytes_eq(a: Seq<u8>, b: Seq<u8>, at: int)
    requires
        0 <= at,
        at + 2 <= a.len(),
        at + 2 <= b.len(),
        a[at] == b[at],
        a[at + 1] == b[at + 1],
    ensures
        le_u16(a, at) == le_u16(b, at),
{
}

/// Proves exact word bounds for any index `0 <= j < run.count` in a contained `DirRun`.
pub(crate) proof fn lemma_dir_run_word_bounds(run: DirRun, limit: int, j: int)
    requires
        dir_run_within(run, limit),
        0 <= j < run.count,
    ensures
        run.offset as int <= run.offset as int + j * run.stride as int,
        run.offset as int + j * run.stride as int + dir_run_word_width(run) <= dir_run_end(run),
        dir_run_end(run) <= limit,
        dir_run_end(run) <= u32::MAX,
{
    assert(0 <= j * run.stride as int
        && j * run.stride as int <= (run.count as int - 1) * run.stride as int) by(nonlinear_arith)
        requires
            0 <= j < run.count,
            run.stride >= 2;
}

/// Proves that `p` with `p % stride >= 4` never falls inside `[idx * stride, idx * stride + 4)`.
proof fn lemma_mod_outside_word(p: int, idx: int, stride: int)
    requires
        stride >= 4,
        idx >= 0,
        p >= 0,
        p % stride >= 4,
    ensures
        !(idx * stride <= p < idx * stride + 4),
{
    if idx * stride <= p && p < idx * stride + 4 {
        let r = p - idx * stride;
        assert(0 <= r < 4 && r < stride);
        vstd::arithmetic::div_mod::lemma_mod_multiples_vanish(idx, r, stride);
        vstd::arithmetic::div_mod::lemma_small_mod(r as nat, stride as nat);
        assert((idx * stride + r) % stride == r);
        assert(p % stride == r);
    }
}

/// Proves that `cur.wrapping_add(delta_u32)` equals exact `cur + delta`.
proof fn lemma_wrapping_add_delta(cur: u32, delta: i64, delta_u32: u32)
    requires
        -(u32::MAX as int) <= delta <= u32::MAX,
        0 <= cur as int + delta as int <= u32::MAX,
        delta_u32 as int == if delta >= 0 { delta as int } else { 0x1_0000_0000int + delta as int },
    ensures
        ((cur as int + delta_u32 as int) % 0x1_0000_0000) == cur as int + delta as int,
{
}

/// Proves that `cur.wrapping_add(delta_u16)` equals exact `cur + delta` for narrow `u16` words.
proof fn lemma_wrapping_add_delta_u16(cur: u16, delta: i64, delta_u16: u16)
    requires
        -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int,
        0 <= cur as int + delta as int <= NARROW_PAYLOAD_LIMIT as int,
        delta_u16 as int == if delta >= 0 { delta as int } else { 0x1_0000int + delta as int },
    ensures
        ((cur as int + delta_u16 as int) % 0x1_0000) == cur as int + delta as int,
{
}

/// Proves that `a.wrapping_add(b)` equals exact `a + b` when `a + b <= usize::MAX`.
proof fn lemma_usize_wrapping_add(a: usize, b: usize)
    requires a as int + b as int <= usize::MAX,
    ensures a.wrapping_add(b) as int == a as int + b as int,
{
    vstd::arithmetic::div_mod::lemma_small_mod(
        (a as int + b as int) as nat,
        (usize::MAX as nat) + 1,
    );
}

/// Cold diagnostic path invoked only after a monotone directory run check fails.
///
/// Re-scans `run` from word `0` with exact precedence (`old > payload_len`, then
/// `old < prev`, then `old < min_valid || old > max_delta_valid`) so every corrupt
/// input reports the exact first offending byte offset and error kind with zero
/// overhead on the happy path.
#[cold]
#[inline(never)]
fn find_first_dir_run_error(
    bytes: &[u8],
    run: DirRun,
    min_valid: u32,
    max_delta_valid: u32,
    _last_start: u32,
    _last_end: u32,
) -> (err: Error)
    requires
        run.stride >= 4,
        run.count > 0,
        _last_start as int == run.offset as int + (run.count as int - 1) * run.stride as int,
        _last_end as int == _last_start as int + 4,
        _last_end as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
    no_unwind
{
    let stride = run.stride as usize;
    let mut at = run.offset as usize;
    let mut prev = 0u32;
    let mut i = 0u32;
    while i < run.count
        invariant
            0 <= i <= run.count,
            run.count > 0,
            stride == run.stride,
            run.stride >= 4,
            _last_start as int == run.offset as int + (run.count as int - 1) * stride,
            _last_end as int == _last_start as int + 4,
            _last_end as usize <= bytes.len(),
            bytes.len() <= u32::MAX,
            i < run.count ==> at == run.offset as int + i as int * stride && at <= _last_start as int,
        decreases run.count - i,
    {
        let old = directory_word(bytes, at);
        if old > run.payload_len {
            return Error::new(ErrorKind::InvalidBoundary, at as u32);
        }
        if run.check_monotone && i > 0 && old < prev {
            return Error::new(ErrorKind::InvalidBoundary, at as u32);
        }
        if old < min_valid || old > max_delta_valid {
            return Error::new(ErrorKind::ArithmeticOverflow, at as u32);
        }
        prev = old;
        if i + 1 < run.count {
            proof {
                assert(at + stride == run.offset as int + (i as int + 1) * stride
                    && at + stride <= _last_start as int) by(nonlinear_arith)
                    requires
                        i + 1 < run.count,
                        stride >= 4,
                        at == run.offset as int + i as int * stride,
                        _last_start as int == run.offset as int + (run.count as int - 1) * stride;
                lemma_usize_wrapping_add(at, stride);
            }
            at = at.wrapping_add(stride);
        }
        i += 1;
    }
    Error::new(ErrorKind::InvalidBoundary, run.offset)
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn check_dir_run_strided<const STRIDE: usize>(
    bytes: &[u8],
    run: DirRun,
    min_valid: u32,
    max_delta_valid: u32,
    last_start: u32,
    last_end: u32,
    Ghost(delta): Ghost<int>,
    Ghost(limit): Ghost<int>,
) -> (result: Result<()>)
    requires
        !run.is_u16,
        4 <= STRIDE <= 64,
        run.stride as usize == STRIDE,
        run.count > 0,
        dir_run_within(run, limit),
        last_start as int == run.offset as int + (run.count as int - 1) * STRIDE,
        last_end as int == last_start as int + 4,
        last_end as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
        delta != 0,
        -(u32::MAX as int) <= delta <= u32::MAX,
        min_valid as int == if delta < 0 { -delta } else { 0int },
        max_delta_valid as int == if delta > 0 { u32::MAX - delta } else { u32::MAX as int },
    ensures
        result.is_ok() ==> dir_run_admissible(bytes@, run, delta),
    no_unwind
{
    let (_, tail) = bytes.split_at(run.offset as usize);
    let (mut rem, _) = tail.split_at((last_end - run.offset) as usize);
    proof {
        assert(rem@ =~= bytes@.subrange(run.offset as int, last_end as int));
        assert(rem.len() == (run.count as int - 1) * STRIDE + 4);
    }
    if run.check_monotone {
        proof { word_subrange(bytes@, run.offset as int, last_end as int, 0); }
        let first = directory_word(rem, 0);
        if first < min_valid {
            return Err(find_first_dir_run_error(
                bytes,
                run,
                min_valid,
                max_delta_valid,
                last_start,
                last_end,
            ));
        }
        let mut prev = first;
        let ghost mut idx = 1int;
        while rem.len() > 4
            invariant
                1 <= idx <= run.count,
                4 <= STRIDE <= 64,
                run.stride as usize == STRIDE,
                dir_run_within(run, limit),
                last_start as int == run.offset as int + (run.count as int - 1) * STRIDE,
                last_end as int == last_start as int + 4,
                last_end as usize <= bytes.len(),
                bytes.len() <= u32::MAX,
                0 <= run.offset as int + (idx - 1) * STRIDE,
                run.offset as int + (idx - 1) * STRIDE + 4 <= last_end as int,
                rem@ == bytes@.subrange(run.offset as int + (idx - 1) * STRIDE, last_end as int),
                rem.len() == (run.count as int - idx) * STRIDE + 4,
                prev == le_word(bytes@, run.offset as int + (idx - 1) * STRIDE),
                forall|j: int| 0 <= j < idx ==> {
                    let w = #[trigger] le_word(bytes@, run.offset as int + j * STRIDE);
                    min_valid <= w && w <= prev
                },
                forall|j: int| 1 <= j < idx ==> {
                    let p = le_word(bytes@, run.offset as int + (j - 1) * STRIDE);
                    let c = #[trigger] le_word(bytes@, run.offset as int + j * STRIDE);
                    p <= c
                },
            decreases run.count as int - idx,
        {
            proof {
                assert(idx < run.count && rem.len() >= STRIDE + 4) by(nonlinear_arith)
                    requires
                        1 <= idx <= run.count,
                        4 <= STRIDE <= 64,
                        rem.len() == (run.count as int - idx) * STRIDE + 4,
                        rem.len() > 4;
                lemma_dir_run_word_bounds(run, limit, idx);
                assert(run.offset as int + idx * STRIDE == run.offset as int + (idx - 1) * STRIDE + STRIDE)
                    by(nonlinear_arith);
                assert((run.count as int - idx) * STRIDE - STRIDE == (run.count as int - (idx + 1)) * STRIDE)
                    by(nonlinear_arith);
            }
            let (_, next) = rem.split_at(STRIDE);
            rem = next;
            proof {
                assert(rem@ =~= bytes@.subrange(run.offset as int + idx * STRIDE, last_end as int));
                word_subrange(bytes@, run.offset as int + idx * STRIDE, last_end as int, 0);
            }
            let old = directory_word(rem, 0);
            if old < prev {
                return Err(find_first_dir_run_error(
                    bytes,
                    run,
                    min_valid,
                    max_delta_valid,
                    last_start,
                    last_end,
                ));
            }
            prev = old;
            proof { idx = idx + 1; }
        }
        proof {
            assert(idx == run.count) by(nonlinear_arith)
                requires
                    1 <= idx <= run.count,
                    4 <= STRIDE <= 64,
                    rem.len() == (run.count as int - idx) * STRIDE + 4,
                    rem.len() <= 4;
        }
        if prev > run.payload_len || prev > max_delta_valid {
            return Err(find_first_dir_run_error(
                bytes,
                run,
                min_valid,
                max_delta_valid,
                last_start,
                last_end,
            ));
        }
        Ok(())
    } else {
        let ghost mut idx = 0int;
        while rem.len() >= STRIDE + 4
            invariant
                0 <= idx < run.count,
                4 <= STRIDE <= 64,
                run.stride as usize == STRIDE,
                dir_run_within(run, limit),
                last_start as int == run.offset as int + (run.count as int - 1) * STRIDE,
                last_end as int == last_start as int + 4,
                last_end as usize <= bytes.len(),
                bytes.len() <= u32::MAX,
                0 <= run.offset as int + idx * STRIDE,
                run.offset as int + idx * STRIDE + 4 <= last_end as int,
                rem@ == bytes@.subrange(run.offset as int + idx * STRIDE, last_end as int),
                rem.len() == (run.count as int - 1 - idx) * STRIDE + 4,
                forall|j: int| 0 <= j < idx ==> {
                    let w = #[trigger] le_word(bytes@, run.offset as int + j * STRIDE);
                    w <= run.payload_len && min_valid <= w && w <= max_delta_valid
                },
            decreases run.count as int - idx,
        {
            proof {
                assert(idx + 1 < run.count) by(nonlinear_arith)
                    requires
                        0 <= idx < run.count,
                        4 <= STRIDE <= 64,
                        rem.len() == (run.count as int - 1 - idx) * STRIDE + 4,
                        rem.len() >= STRIDE + 4;
                lemma_dir_run_word_bounds(run, limit, idx);
                lemma_dir_run_word_bounds(run, limit, idx + 1);
                word_subrange(bytes@, run.offset as int + idx * STRIDE, last_end as int, 0);
            }
            let old = directory_word(rem, 0);
            if old > run.payload_len {
                return Err(Error::new(ErrorKind::InvalidBoundary, last_end - (rem.len() as u32)));
            }
            if old < min_valid || old > max_delta_valid {
                return Err(Error::new(ErrorKind::ArithmeticOverflow, last_end - (rem.len() as u32)));
            }
            proof {
                assert(run.offset as int + (idx + 1) * STRIDE == run.offset as int + idx * STRIDE + STRIDE)
                    by(nonlinear_arith);
                assert((run.count as int - 1 - idx) * STRIDE - STRIDE == (run.count as int - 1 - (idx + 1)) * STRIDE)
                    by(nonlinear_arith);
            }
            let (_, next) = rem.split_at(STRIDE);
            rem = next;
            proof {
                assert(rem@ =~= bytes@.subrange(run.offset as int + (idx + 1) * STRIDE, last_end as int));
                idx = idx + 1;
            }
        }
        proof {
            assert(idx == run.count - 1) by(nonlinear_arith)
                requires
                    0 <= idx < run.count,
                    4 <= STRIDE <= 64,
                    rem.len() == (run.count as int - 1 - idx) * STRIDE + 4,
                    rem.len() < STRIDE + 4;
            lemma_dir_run_word_bounds(run, limit, idx);
            word_subrange(bytes@, run.offset as int + idx * STRIDE, last_end as int, 0);
        }
        let last_word = directory_word(rem, 0);
        if last_word > run.payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, last_start));
        }
        if last_word < min_valid || last_word > max_delta_valid {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, last_start));
        }
        Ok(())
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn check_dir_run_generic(
    bytes: &[u8],
    run: DirRun,
    min_valid: u32,
    max_delta_valid: u32,
    last_start: u32,
    _last_end: u32,
    Ghost(delta): Ghost<int>,
    Ghost(limit): Ghost<int>,
) -> (result: Result<()>)
    requires
        !run.is_u16,
        run.stride >= 4,
        run.count > 0,
        dir_run_within(run, limit),
        last_start as int == run.offset as int + (run.count as int - 1) * run.stride as int,
        _last_end as int == last_start as int + 4,
        _last_end as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
        delta != 0,
        -(u32::MAX as int) <= delta <= u32::MAX,
        min_valid as int == if delta < 0 { -delta } else { 0int },
        max_delta_valid as int == if delta > 0 { u32::MAX - delta } else { u32::MAX as int },
    ensures
        result.is_ok() ==> dir_run_admissible(bytes@, run, delta),
    no_unwind
{
    let stride = run.stride as usize;
    let last_at = last_start as usize;
    let mut at = run.offset as usize;
    if run.check_monotone {
        let first = directory_word(bytes, at);
        if first < min_valid {
            return Err(find_first_dir_run_error(
                bytes,
                run,
                min_valid,
                max_delta_valid,
                last_start,
                _last_end,
            ));
        }
        let mut prev = first;
        let ghost mut idx = 1int;
        while at < last_at
            invariant
                1 <= idx <= run.count,
                stride == run.stride,
                run.stride >= 4,
                last_at == last_start as usize,
                last_at == run.offset as int + (run.count as int - 1) * stride,
                last_at + 4 == _last_end,
                _last_end as usize <= bytes.len(),
                bytes.len() <= u32::MAX,
                at == run.offset as int + (idx - 1) * stride,
                at <= last_at,
                prev == le_word(bytes@, run.offset as int + (idx - 1) * stride),
                forall|j: int| 0 <= j < idx ==> {
                    let w = #[trigger] le_word(bytes@, run.offset as int + j * stride);
                    min_valid <= w && w <= prev
                },
                forall|j: int| 1 <= j < idx ==> {
                    let p = le_word(bytes@, run.offset as int + (j - 1) * stride);
                    let c = #[trigger] le_word(bytes@, run.offset as int + j * stride);
                    p <= c
                },
            decreases run.count as int - idx,
        {
            proof {
                assert(idx < run.count) by(nonlinear_arith)
                    requires
                        1 <= idx <= run.count,
                        stride >= 4,
                        at == run.offset as int + (idx - 1) * stride,
                        last_at == run.offset as int + (run.count as int - 1) * stride,
                        at < last_at;
                assert(at + stride == run.offset as int + idx * stride && at + stride <= last_at)
                    by(nonlinear_arith)
                    requires
                        idx < run.count,
                        stride >= 4,
                        at == run.offset as int + (idx - 1) * stride,
                        last_at == run.offset as int + (run.count as int - 1) * stride;
                lemma_usize_wrapping_add(at, stride);
            }
            at = at.wrapping_add(stride);
            let old = directory_word(bytes, at);
            if old < prev {
                return Err(find_first_dir_run_error(
                    bytes,
                    run,
                    min_valid,
                    max_delta_valid,
                    last_start,
                    _last_end,
                ));
            }
            prev = old;
            proof { idx = idx + 1; }
        }
        proof {
            assert(idx == run.count) by(nonlinear_arith)
                requires
                    1 <= idx <= run.count,
                    stride >= 4,
                    at == run.offset as int + (idx - 1) * stride,
                    last_at == run.offset as int + (run.count as int - 1) * stride,
                    at == last_at;
        }
        if prev > run.payload_len || prev > max_delta_valid {
            return Err(find_first_dir_run_error(
                bytes,
                run,
                min_valid,
                max_delta_valid,
                last_start,
                _last_end,
            ));
        }
        Ok(())
    } else {
        let ghost mut idx = 0int;
        while at < last_at
            invariant
                0 <= idx < run.count,
                stride == run.stride,
                run.stride >= 4,
                last_at == run.offset as int + (run.count as int - 1) * stride,
                last_at + 4 == _last_end,
                _last_end as usize <= bytes.len(),
                bytes.len() <= u32::MAX,
                at == run.offset as int + idx * stride,
                at <= last_at,
                forall|j: int| 0 <= j < idx ==> {
                    let w = #[trigger] le_word(bytes@, run.offset as int + j * stride);
                    w <= run.payload_len && min_valid <= w && w <= max_delta_valid
                },
            decreases run.count as int - idx,
        {
            let old = directory_word(bytes, at);
            if old > run.payload_len {
                return Err(Error::new(ErrorKind::InvalidBoundary, at as u32));
            }
            if old < min_valid || old > max_delta_valid {
                return Err(Error::new(ErrorKind::ArithmeticOverflow, at as u32));
            }
            proof {
                assert(idx + 1 < run.count) by(nonlinear_arith)
                    requires
                        0 <= idx < run.count,
                        stride >= 4,
                        at == run.offset as int + idx * stride,
                        last_at == run.offset as int + (run.count as int - 1) * stride,
                        at < last_at;
                assert(at + stride == run.offset as int + (idx + 1) * stride && at + stride <= last_at)
                    by(nonlinear_arith)
                    requires
                        idx + 1 < run.count,
                        stride >= 4,
                        at == run.offset as int + idx * stride,
                        last_at == run.offset as int + (run.count as int - 1) * stride;
                lemma_usize_wrapping_add(at, stride);
            }
            at = at.wrapping_add(stride);
            proof { idx = idx + 1; }
        }
        proof {
            assert(idx == run.count - 1) by(nonlinear_arith)
                requires
                    0 <= idx < run.count,
                    stride >= 4,
                    at == run.offset as int + idx * stride,
                    last_at == run.offset as int + (run.count as int - 1) * stride,
                    at == last_at;
        }
        let last_word = directory_word(bytes, at);
        if last_word > run.payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, last_start));
        }
        if last_word < min_valid || last_word > max_delta_valid {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, last_start));
        }
        Ok(())
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn check_dir_run_u16(
    bytes: &[u8],
    run: DirRun,
    min_valid: u32,
    max_delta_valid: u32,
    _last_start: u32,
    last_end: u32,
    Ghost(delta): Ghost<int>,
    Ghost(limit): Ghost<int>,
) -> (result: Result<()>)
    requires
        run.is_u16,
        run.stride == 2,
        run.count > 0,
        dir_run_within(run, limit),
        _last_start as int == run.offset as int + (run.count as int - 1) * 2,
        last_end as int == _last_start as int + 2,
        last_end as usize <= bytes.len(),
        bytes.len() <= u32::MAX,
        delta != 0,
        -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int,
        min_valid as int == if delta < 0 { -delta } else { 0int },
        max_delta_valid as int == (NARROW_PAYLOAD_LIMIT as int) - delta,
    ensures
        result.is_ok() ==> dir_run_admissible(bytes@, run, delta),
    no_unwind
{
    let (_, tail) = bytes.split_at(run.offset as usize);
    let (mut rem, _) = tail.split_at((last_end - run.offset) as usize);
    let mut prev: u32 = 0;
    let ghost mut idx = 0int;
    proof {
        assert(rem@ =~= bytes@.subrange(run.offset as int, last_end as int));
        assert(rem.len() == (run.count as int) * 2);
    }
    while rem.len() >= 2
        invariant
            run.is_u16,
            run.stride == 2,
            0 <= idx <= run.count,
            dir_run_within(run, limit),
            _last_start as int == run.offset as int + (run.count as int - 1) * 2,
            last_end as int == _last_start as int + 2,
            last_end as usize <= bytes.len(),
            bytes.len() <= u32::MAX,
            rem@ == bytes@.subrange(run.offset as int + idx * 2, last_end as int),
            rem.len() == (run.count as int - idx) * 2,
            idx > 0 ==> prev as int == le_u16(bytes@, run.offset as int + (idx - 1) * 2),
            forall|j: int| 0 <= j < idx ==> {
                let w = #[trigger] le_u16(bytes@, run.offset as int + j * 2);
                w <= run.payload_len && min_valid <= w && w <= max_delta_valid
            },
            run.check_monotone ==> forall|j: int| 1 <= j < idx ==> {
                let p = le_u16(bytes@, run.offset as int + (j - 1) * 2);
                let c = #[trigger] le_u16(bytes@, run.offset as int + j * 2);
                p <= c
            },
        decreases run.count as int - idx,
    {
        proof {
            assert(idx < run.count);
            lemma_dir_run_word_bounds(run, limit, idx);
            u16_subrange(bytes@, run.offset as int + idx * 2, last_end as int, 0);
        }
        let old = read_contained_u16(rem, 0) as u32;
        let cur_off = last_end - (rem.len() as u32);
        if old > run.payload_len {
            return Err(Error::new(ErrorKind::InvalidBoundary, cur_off));
        }
        if run.check_monotone && cur_off > run.offset && old < prev {
            return Err(Error::new(ErrorKind::InvalidBoundary, cur_off));
        }
        if old < min_valid || old > max_delta_valid {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, cur_off));
        }
        prev = old;
        let (_, next) = rem.split_at(2);
        rem = next;
        proof {
            assert(rem@ =~= bytes@.subrange(run.offset as int + (idx + 1) * 2, last_end as int));
            idx = idx + 1;
        }
    }
    proof {
        assert(idx == run.count);
    }
    Ok(())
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
                && (delta != 0 && run.count > 0 ==>
                    (if run.is_u16 {
                        -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
                    } else {
                        -(u32::MAX as int) <= delta <= u32::MAX
                    })
                    && dir_run_admissible(bytes@, run, delta as int)),
            Err(_) => true,
        },
    no_unwind
{
    if run.is_u16 {
        if run.stride != 2 {
            return Err(Error::new(ErrorKind::InvalidSchema, run.offset));
        }
        if run.count == 0 {
            return Ok(run.offset);
        }
        let span_count = run.count - 1;
        let span_bytes = match (span_count as u64).checked_mul(2u64) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
        };
        let last_start = match (run.offset as u64).checked_add(span_bytes) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
        };
        let last_end = match last_start.checked_add(2) {
            Some(v) if v <= u32::MAX as u64 => v as u32,
            _ => return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset)),
        };
        if last_end > limit {
            return Err(Error::new(ErrorKind::InvalidBoundary, run.offset));
        }
        if delta == 0 {
            return Ok(last_end);
        }
        if delta < -(u16::MAX as i64) || delta > NARROW_PAYLOAD_LIMIT as i64 {
            return Err(Error::new(ErrorKind::ArithmeticOverflow, run.offset));
        }
        let min_valid: u32 = if delta < 0 { (-delta) as u32 } else { 0u32 };
        let max_delta_valid: u32 = ((NARROW_PAYLOAD_LIMIT as i64) - delta) as u32;
        return match check_dir_run_u16(
            bytes,
            run,
            min_valid,
            max_delta_valid,
            last_start as u32,
            last_end,
            Ghost(delta as int),
            Ghost(limit as int),
        ) {
            Ok(()) => Ok(last_end),
            Err(e) => Err(e),
        };
    }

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
    let min_valid: u32 = if delta < 0 { (-delta) as u32 } else { 0u32 };
    let max_delta_valid: u32 = if delta > 0 { u32::MAX - (delta as u32) } else { u32::MAX };
    let check_res = if run.stride == 4 {
        check_dir_run_strided::<4>(
            bytes,
            run,
            min_valid,
            max_delta_valid,
            last_start as u32,
            last_end,
            Ghost(delta as int),
            Ghost(limit as int),
        )
    } else if run.stride == 8 {
        check_dir_run_strided::<8>(
            bytes,
            run,
            min_valid,
            max_delta_valid,
            last_start as u32,
            last_end,
            Ghost(delta as int),
            Ghost(limit as int),
        )
    } else if run.stride == 36 {
        check_dir_run_strided::<36>(
            bytes,
            run,
            min_valid,
            max_delta_valid,
            last_start as u32,
            last_end,
            Ghost(delta as int),
            Ghost(limit as int),
        )
    } else {
        check_dir_run_generic(
            bytes,
            run,
            min_valid,
            max_delta_valid,
            last_start as u32,
            last_end,
            Ghost(delta as int),
            Ghost(limit as int),
        )
    };
    match check_res {
        Ok(()) => Ok(last_end),
        Err(e) => Err(e),
    }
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
        result.is_ok() ==> {
            &&& dir_runs_non_overlapping(runs@, limit as int)
            &&& dir_runs_disjoint_from_count(runs@, count_patch)
            &&& forall|k: int| 0 <= k < runs.len() ==>
                    dir_run_within(#[trigger] runs@[k], limit as int)
                    && (delta != 0 && runs@[k].count > 0 ==>
                        (if runs@[k].is_u16 {
                            -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
                        } else {
                            -(u32::MAX as int) <= delta <= u32::MAX
                        })
                        && dir_run_admissible(bytes@, runs@[k], delta as int))
        },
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
            forall|k: int| 0 <= k < r && (#[trigger] runs@[k]).count > 0
                ==> dir_run_end(runs@[k]) <= prev_end as int,
            forall|r1: int, r2: int|
                0 <= r1 < r2 < r
                && (#[trigger] runs@[r1]).count > 0
                && (#[trigger] runs@[r2]).count > 0
                ==> dir_run_end(runs@[r1]) <= runs@[r2].offset as int,
            match count_patch {
                None => true,
                Some(c) => forall|k: int| 0 <= k < r && (#[trigger] runs@[k]).count > 0
                    ==> dir_run_end(runs@[k]) <= c.offset as int
                        || c.offset as int + 4 <= runs@[k].offset as int,
            },
            forall|k: int| 0 <= k < r ==>
                dir_run_within(#[trigger] runs@[k], limit as int)
                && (delta != 0 && runs@[k].count > 0 ==>
                    (if runs@[k].is_u16 {
                        -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
                    } else {
                        -(u32::MAX as int) <= delta <= u32::MAX
                    })
                    && dir_run_admissible(bytes@, runs@[k], delta as int)),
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
/// Used by multi-step compaction paths (`remove_sorted`) to guarantee zero writes on error
/// (zero writes on `Err`) using the exact same verified check as `splice_region`.
#[inline]
pub fn preflight_dir_runs(
    bytes: &[u8],
    runs: &[DirRun],
    delta: i64,
    limit: u32,
    count_patch: Option<CountPatch>,
) -> (result: Result<()>)
    ensures
        result.is_ok() ==> {
            &&& bytes@.len() <= u32::MAX
            &&& limit as int <= bytes@.len()
            &&& dir_runs_non_overlapping(runs@, limit as int)
            &&& dir_runs_disjoint_from_count(runs@, count_patch)
            &&& (delta != 0 ==> forall|k: int| 0 <= k < runs.len() ==>
                    ((#[trigger] runs@[k]).count > 0 ==>
                        (if runs@[k].is_u16 {
                            -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
                        } else {
                            -(u32::MAX as int) <= delta <= u32::MAX
                        }))
                    && dir_run_admissible(bytes@, runs@[k], delta as int))
        },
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

/// Reads and updates a single prechecked little-endian `u32` word in place with `wrapping_add`.
#[inline(always)]
fn add_word_at(bytes: &mut [u8], at: usize, delta_u32: u32)
    requires at + 4 <= old(bytes).len(),
    ensures
        final(bytes).len() == old(bytes).len(),
        le_word(final(bytes)@, at as int)
            == ((le_word(old(bytes)@, at as int) + delta_u32 as int) % 0x1_0000_0000),
        forall|p: int| 0 <= p < old(bytes).len() && !(at <= p < at + 4)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let (_, suffix) = bytes.split_at_mut(at);
    let (word, _) = suffix.split_at_mut(4);
    let cur = directory_word(word, 0);
    let next = cur.wrapping_add(delta_u32);
    write_directory_word(word, 0, next);
    proof {
        assert(le_word(word@, 0) == next as int);
        assert(next as int == ((cur as int + delta_u32 as int) % 0x1_0000_0000));
        word_subrange(old(bytes)@, at as int, at as int + 4, 0);
        word_subrange(bytes@, at as int, at as int + 4, 0);
    }
}

#[inline(always)]
fn patch_window_strided<const STRIDE: usize>(
    window: &mut [u8],
    _count: u32,
    delta_u32: u32,
    Ghost(delta): Ghost<i64>,
)
    requires
        STRIDE >= 4,
        _count > 0,
        old(window).len() == (_count as int - 1) * STRIDE + 4,
        old(window).len() <= u32::MAX,
        -(u32::MAX as int) <= delta <= u32::MAX,
        delta_u32 as int == if delta >= 0 { delta as int } else { 0x1_0000_0000int + delta as int },
        forall|j: int| 0 <= j < _count ==> {
            let w = #[trigger] le_word(old(window)@, j * STRIDE);
            0 <= w + delta <= u32::MAX
        },
    ensures
        final(window).len() == old(window).len(),
        forall|j: int| 0 <= j < _count ==>
            #[trigger] le_word(final(window)@, j * STRIDE)
                == le_word(old(window)@, j * STRIDE) + delta,
        forall|p: int| 0 <= p < old(window).len() && p % (STRIDE as int) >= 4
            ==> #[trigger] final(window)@[p] == old(window)@[p],
    no_unwind
{
    let ghost before = window@;
    let last_at = window.len() - 4;
    let mut at = 0usize;
    let ghost mut idx = 0int;
    while at < last_at
        invariant
            0 <= idx < _count,
            STRIDE >= 4,
            window.len() == before.len(),
            window.len() == (_count as int - 1) * STRIDE + 4,
            window.len() <= u32::MAX,
            last_at == (_count as int - 1) * STRIDE,
            at == idx * STRIDE,
            at <= last_at,
            -(u32::MAX as int) <= delta <= u32::MAX,
            delta_u32 as int == if delta >= 0 { delta as int } else { 0x1_0000_0000int + delta as int },
            forall|j: int| 0 <= j < _count ==> {
                let w = #[trigger] le_word(before, j * STRIDE);
                0 <= w + delta <= u32::MAX
            },
            forall|j: int| 0 <= j < idx ==>
                #[trigger] le_word(window@, j * STRIDE) == le_word(before, j * STRIDE) + delta,
            forall|p: int| at <= p < before.len() ==> #[trigger] window@[p] == before[p],
            forall|p: int| 0 <= p < before.len() && p % (STRIDE as int) >= 4
                ==> #[trigger] window@[p] == before[p],
        decreases _count as int - idx,
    {
        let ghost pre_step = window@;
        proof {
            assert(le_word(window@, at as int) == le_word(before, idx * STRIDE));
            lemma_wrapping_add_delta(le_word(before, idx * STRIDE) as u32, delta, delta_u32);
        }
        add_word_at(window, at, delta_u32);
        proof {
            assert(idx + 1 < _count) by(nonlinear_arith)
                requires
                    0 <= idx < _count,
                    STRIDE >= 4,
                    at == idx * STRIDE,
                    last_at == (_count as int - 1) * STRIDE,
                    at < last_at;
            assert(at + STRIDE == (idx + 1) * STRIDE && at + STRIDE <= last_at)
                by(nonlinear_arith)
                requires
                    idx + 1 < _count,
                    STRIDE >= 4,
                    at == idx * STRIDE,
                    last_at == (_count as int - 1) * STRIDE;
            assert forall|j: int| 0 <= j < idx + 1 implies
                #[trigger] le_word(window@, j * STRIDE) == le_word(before, j * STRIDE) + delta
            by {
                if j < idx {
                    assert(j * STRIDE + 4 <= idx * STRIDE) by(nonlinear_arith)
                        requires 0 <= j < idx, STRIDE >= 4;
                    assert(le_word(window@, j * STRIDE) == le_word(pre_step, j * STRIDE));
                }
            }
            assert forall|p: int| 0 <= p < before.len() && p % (STRIDE as int) >= 4
                implies #[trigger] window@[p] == before[p]
            by {
                lemma_mod_outside_word(p, idx, STRIDE as int);
                assert(window@[p] == pre_step[p]);
            }
            lemma_usize_wrapping_add(at, STRIDE);
        }
        at = at.wrapping_add(STRIDE);
        proof { idx = idx + 1; }
    }
    let ghost pre_last = window@;
    proof {
        assert(idx == _count - 1) by(nonlinear_arith)
            requires
                0 <= idx < _count,
                STRIDE >= 4,
                at == idx * STRIDE,
                last_at == (_count as int - 1) * STRIDE,
                at == last_at;
        assert(le_word(window@, at as int) == le_word(before, idx * STRIDE));
        lemma_wrapping_add_delta(le_word(before, idx * STRIDE) as u32, delta, delta_u32);
    }
    add_word_at(window, at, delta_u32);
    proof {
        assert forall|j: int| 0 <= j < _count implies
            #[trigger] le_word(window@, j * STRIDE) == le_word(before, j * STRIDE) + delta
        by {
            if j < idx {
                assert(j * STRIDE + 4 <= idx * STRIDE) by(nonlinear_arith)
                    requires 0 <= j < idx, STRIDE >= 4;
                assert(le_word(window@, j * STRIDE) == le_word(pre_last, j * STRIDE));
            }
        }
        assert forall|p: int| 0 <= p < before.len() && p % (STRIDE as int) >= 4
            implies #[trigger] window@[p] == before[p]
        by {
            lemma_mod_outside_word(p, idx, STRIDE as int);
            assert(window@[p] == pre_last[p]);
        }
    }
}

#[inline(always)]
fn patch_window_generic(
    window: &mut [u8],
    _count: u32,
    stride: usize,
    delta_u32: u32,
    Ghost(delta): Ghost<i64>,
)
    requires
        stride >= 4,
        _count > 0,
        old(window).len() == (_count as int - 1) * stride + 4,
        old(window).len() <= u32::MAX,
        -(u32::MAX as int) <= delta <= u32::MAX,
        delta_u32 as int == if delta >= 0 { delta as int } else { 0x1_0000_0000int + delta as int },
        forall|j: int| 0 <= j < _count ==> {
            let w = #[trigger] le_word(old(window)@, j * stride);
            0 <= w + delta <= u32::MAX
        },
    ensures
        final(window).len() == old(window).len(),
        forall|j: int| 0 <= j < _count ==>
            #[trigger] le_word(final(window)@, j * stride)
                == le_word(old(window)@, j * stride) + delta,
        forall|p: int| 0 <= p < old(window).len() && p % (stride as int) >= 4
            ==> #[trigger] final(window)@[p] == old(window)@[p],
    no_unwind
{
    let ghost before = window@;
    let last_at = window.len() - 4;
    let mut at = 0usize;
    let ghost mut idx = 0int;
    while at < last_at
        invariant
            0 <= idx < _count,
            stride >= 4,
            window.len() == before.len(),
            window.len() == (_count as int - 1) * stride + 4,
            window.len() <= u32::MAX,
            last_at == (_count as int - 1) * stride,
            at == idx * stride,
            at <= last_at,
            -(u32::MAX as int) <= delta <= u32::MAX,
            delta_u32 as int == if delta >= 0 { delta as int } else { 0x1_0000_0000int + delta as int },
            forall|j: int| 0 <= j < _count ==> {
                let w = #[trigger] le_word(before, j * stride);
                0 <= w + delta <= u32::MAX
            },
            forall|j: int| 0 <= j < idx ==>
                #[trigger] le_word(window@, j * stride) == le_word(before, j * stride) + delta,
            forall|p: int| at <= p < before.len() ==> #[trigger] window@[p] == before[p],
            forall|p: int| 0 <= p < before.len() && p % (stride as int) >= 4
                ==> #[trigger] window@[p] == before[p],
        decreases _count as int - idx,
    {
        let ghost pre_step = window@;
        proof {
            assert(le_word(window@, at as int) == le_word(before, idx * stride));
            lemma_wrapping_add_delta(le_word(before, idx * stride) as u32, delta, delta_u32);
        }
        add_word_at(window, at, delta_u32);
        proof {
            assert(idx + 1 < _count) by(nonlinear_arith)
                requires
                    0 <= idx < _count,
                    stride >= 4,
                    at == idx * stride,
                    last_at == (_count as int - 1) * stride,
                    at < last_at;
            assert(at + stride == (idx + 1) * stride && at + stride <= last_at)
                by(nonlinear_arith)
                requires
                    idx + 1 < _count,
                    stride >= 4,
                    at == idx * stride,
                    last_at == (_count as int - 1) * stride;
            assert forall|j: int| 0 <= j < idx + 1 implies
                #[trigger] le_word(window@, j * stride) == le_word(before, j * stride) + delta
            by {
                if j < idx {
                    assert(j * stride + 4 <= idx * stride) by(nonlinear_arith)
                        requires 0 <= j < idx, stride >= 4;
                    assert(le_word(window@, j * stride) == le_word(pre_step, j * stride));
                }
            }
            assert forall|p: int| 0 <= p < before.len() && p % (stride as int) >= 4
                implies #[trigger] window@[p] == before[p]
            by {
                lemma_mod_outside_word(p, idx, stride as int);
                assert(window@[p] == pre_step[p]);
            }
            lemma_usize_wrapping_add(at, stride);
        }
        at = at.wrapping_add(stride);
        proof { idx = idx + 1; }
    }
    let ghost pre_last = window@;
    proof {
        assert(idx == _count - 1) by(nonlinear_arith)
            requires
                0 <= idx < _count,
                stride >= 4,
                at == idx * stride,
                last_at == (_count as int - 1) * stride,
                at == last_at;
        assert(le_word(window@, at as int) == le_word(before, idx * stride));
        lemma_wrapping_add_delta(le_word(before, idx * stride) as u32, delta, delta_u32);
    }
    add_word_at(window, at, delta_u32);
    proof {
        assert forall|j: int| 0 <= j < _count implies
            #[trigger] le_word(window@, j * stride) == le_word(before, j * stride) + delta
        by {
            if j < idx {
                assert(j * stride + 4 <= idx * stride) by(nonlinear_arith)
                    requires 0 <= j < idx, stride >= 4;
                assert(le_word(window@, j * stride) == le_word(pre_last, j * stride));
            }
        }
        assert forall|p: int| 0 <= p < before.len() && p % (stride as int) >= 4
            implies #[trigger] window@[p] == before[p]
        by {
            lemma_mod_outside_word(p, idx, stride as int);
            assert(window@[p] == pre_last[p]);
        }
    }
}

/// Reads and updates a single prechecked little-endian `u16` word in place with `wrapping_add`.
#[inline(always)]
fn add_u16_at(bytes: &mut [u8], at: usize, delta_u16: u16)
    requires at + 2 <= old(bytes).len(),
    ensures
        final(bytes).len() == old(bytes).len(),
        le_u16(final(bytes)@, at as int)
            == ((le_u16(old(bytes)@, at as int) + delta_u16 as int) % 0x1_0000),
        forall|p: int| 0 <= p < old(bytes).len() && !(at <= p < at + 2)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let (_, suffix) = bytes.split_at_mut(at);
    let (word, _) = suffix.split_at_mut(2);
    let cur = read_contained_u16(word, 0);
    let next = cur.wrapping_add(delta_u16);
    write_contained_u16(word, 0, next);
    proof {
        assert(le_u16(word@, 0) == next as int);
        assert(next as int == ((cur as int + delta_u16 as int) % 0x1_0000));
        u16_subrange(old(bytes)@, at as int, at as int + 2, 0);
        u16_subrange(bytes@, at as int, at as int + 2, 0);
    }
}

#[inline(always)]
fn patch_window_u16(
    window: &mut [u8],
    _count: u32,
    delta_u16: u16,
    Ghost(delta): Ghost<i64>,
)
    requires
        _count > 0,
        old(window).len() == (_count as int) * 2,
        old(window).len() <= u32::MAX,
        -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int,
        delta_u16 as int == if delta >= 0 { delta as int } else { 0x1_0000int + delta as int },
        forall|j: int| 0 <= j < _count ==> {
            let w = #[trigger] le_u16(old(window)@, j * 2);
            0 <= w + delta <= NARROW_PAYLOAD_LIMIT as int
        },
    ensures
        final(window).len() == old(window).len(),
        forall|j: int| 0 <= j < _count ==>
            #[trigger] le_u16(final(window)@, j * 2)
                == le_u16(old(window)@, j * 2) + delta,
    no_unwind
{
    let ghost before = window@;
    let mut at = 0usize;
    let ghost mut idx = 0int;
    while at < window.len()
        invariant
            0 <= idx <= _count,
            window.len() == before.len(),
            window.len() == (_count as int) * 2,
            window.len() <= u32::MAX,
            at == idx * 2,
            -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int,
            delta_u16 as int == if delta >= 0 { delta as int } else { 0x1_0000int + delta as int },
            forall|j: int| 0 <= j < _count ==> {
                let w = #[trigger] le_u16(before, j * 2);
                0 <= w + delta <= NARROW_PAYLOAD_LIMIT as int
            },
            forall|j: int| 0 <= j < idx ==>
                #[trigger] le_u16(window@, j * 2) == le_u16(before, j * 2) + delta,
            forall|p: int| at <= p < before.len() ==> #[trigger] window@[p] == before[p],
        decreases _count as int - idx,
    {
        let ghost pre_step = window@;
        proof {
            assert(idx < _count);
            assert(le_u16(window@, at as int) == le_u16(before, idx * 2));
            lemma_wrapping_add_delta_u16(le_u16(before, idx * 2) as u16, delta, delta_u16);
        }
        add_u16_at(window, at, delta_u16);
        proof {
            assert forall|j: int| 0 <= j < idx + 1 implies
                #[trigger] le_u16(window@, j * 2) == le_u16(before, j * 2) + delta
            by {
                if j < idx {
                    assert(j * 2 + 2 <= idx * 2);
                    assert(le_u16(window@, j * 2) == le_u16(pre_step, j * 2));
                }
            };
        }
        at += 2;
        proof { idx = idx + 1; }
    }
    proof {
        assert(idx == _count);
    }
}

#[inline(always)]
#[verifier::spinoff_prover]
fn patch_run_words(bytes: &mut [u8], run: DirRun, delta: i64, _limit: u32)
    requires
        _limit as usize <= old(bytes).len(),
        old(bytes).len() <= u32::MAX,
        dir_run_within(run, _limit as int),
        delta != 0 && run.count > 0 ==>
            (if run.is_u16 {
                -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
            } else {
                -(u32::MAX as int) <= delta <= u32::MAX
            })
            && dir_run_admissible(old(bytes)@, run, delta as int),
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() && !in_dir_run(p, run)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
        !run.is_u16 ==> forall|j: int| 0 <= j < run.count ==>
            #[trigger] le_word(final(bytes)@, run.offset as int + j * run.stride as int)
                == le_word(old(bytes)@, run.offset as int + j * run.stride as int) + delta,
        run.is_u16 ==> forall|j: int| 0 <= j < run.count ==>
            #[trigger] le_u16(final(bytes)@, run.offset as int + j * run.stride as int)
                == le_u16(old(bytes)@, run.offset as int + j * run.stride as int) + delta,
    no_unwind
{
    if delta == 0 || run.count == 0 {
        return;
    }
    let ghost before = bytes@;
    if run.is_u16 {
        let delta_u16: u16 = if delta >= 0 {
            delta as u16
        } else {
            (0x1_0000i64 + delta) as u16
        };
        let span_bytes = ((run.count - 1) as usize) * 2;
        let win_len = span_bytes + 2;
        let (_, tail) = bytes.split_at_mut(run.offset as usize);
        let (window, _) = tail.split_at_mut(win_len);
        proof {
            assert(win_len == (run.count as int) * 2);
            assert(window@ =~= before.subrange(run.offset as int, dir_run_end(run)));
            assert forall|j: int| 0 <= j < run.count implies {
                let w = #[trigger] le_u16(window@, j * 2);
                0 <= w + delta <= NARROW_PAYLOAD_LIMIT as int
            } by {
                lemma_dir_run_word_bounds(run, _limit as int, j);
                u16_subrange(before, run.offset as int, dir_run_end(run), j * 2);
            };
        }
        patch_window_u16(window, run.count, delta_u16, Ghost(delta));
        proof {
            assert(bytes@.subrange(run.offset as int, dir_run_end(run)) =~= window@);
            assert forall|p: int| 0 <= p < before.len() && !in_dir_run(p, run)
                implies #[trigger] bytes@[p] == before[p]
            by {
                if run.offset as int <= p && p < dir_run_end(run) {
                    assert((p - run.offset as int) % 2 < 2);
                    assert(in_dir_run(p, run));
                }
            };
            assert forall|j: int| 0 <= j < run.count implies
                #[trigger] le_u16(bytes@, run.offset as int + j * run.stride as int)
                    == le_u16(before, run.offset as int + j * run.stride as int) + delta
            by {
                lemma_dir_run_word_bounds(run, _limit as int, j);
                u16_subrange(bytes@, run.offset as int, dir_run_end(run), j * 2);
                u16_subrange(before, run.offset as int, dir_run_end(run), j * 2);
            };
        }
        return;
    }

    let delta_u32: u32 = if delta >= 0 {
        delta as u32
    } else {
        (0x1_0000_0000i64 + delta) as u32
    };
    let span_bytes = ((run.count - 1) as usize) * (run.stride as usize);
    let win_len = span_bytes + 4;
    let (_, tail) = bytes.split_at_mut(run.offset as usize);
    let (window, _) = tail.split_at_mut(win_len);
    proof {
        assert(window@ =~= before.subrange(run.offset as int, dir_run_end(run)));
        assert forall|j: int| 0 <= j < run.count implies {
            let w = #[trigger] le_word(window@, j * run.stride as int);
            0 <= w + delta <= u32::MAX
        } by {
            lemma_dir_run_word_bounds(run, _limit as int, j);
            word_subrange(before, run.offset as int, dir_run_end(run), j * run.stride as int);
        }
    }
    if run.stride == 4 {
        patch_window_strided::<4>(window, run.count, delta_u32, Ghost(delta));
    } else if run.stride == 8 {
        patch_window_strided::<8>(window, run.count, delta_u32, Ghost(delta));
    } else if run.stride == 36 {
        patch_window_strided::<36>(window, run.count, delta_u32, Ghost(delta));
    } else {
        patch_window_generic(window, run.count, run.stride as usize, delta_u32, Ghost(delta));
    }
    proof {
        assert(bytes@.subrange(run.offset as int, dir_run_end(run)) =~= window@);
        assert forall|p: int| 0 <= p < before.len() && !in_dir_run(p, run)
            implies #[trigger] bytes@[p] == before[p]
        by {
            if run.offset as int <= p && p < dir_run_end(run) {
                let rel = p - run.offset as int;
                assert(rel % (run.stride as int) >= 4);
                assert(bytes@[p] == window@[rel]);
            }
        }
        assert forall|j: int| 0 <= j < run.count implies
            #[trigger] le_word(bytes@, run.offset as int + j * run.stride as int)
                == le_word(before, run.offset as int + j * run.stride as int) + delta
        by {
            lemma_dir_run_word_bounds(run, _limit as int, j);
            word_subrange(bytes@, run.offset as int, dir_run_end(run), j * run.stride as int);
            word_subrange(before, run.offset as int, dir_run_end(run), j * run.stride as int);
        }
    }
}

#[inline(always)]
fn patch_runs_prefix(bytes: &mut [u8], runs: &[DirRun], delta: i64, limit: u32)
    requires
        limit as usize <= old(bytes).len(),
        old(bytes).len() <= u32::MAX,
        dir_runs_non_overlapping(runs@, limit as int),
        forall|j: int| 0 <= j < runs.len() && delta != 0 && (#[trigger] runs@[j]).count > 0 ==>
            (if runs@[j].is_u16 {
                -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
            } else {
                -(u32::MAX as int) <= delta <= u32::MAX
            })
            && dir_run_admissible(old(bytes)@, runs@[j], delta as int),
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() && !in_runs(p, runs@)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
        forall|r: int, j: int|
            0 <= r < runs.len() && !runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                #[trigger] le_word(final(bytes)@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_word(old(bytes)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta,
        forall|r: int, j: int|
            0 <= r < runs.len() && runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                #[trigger] le_u16(final(bytes)@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_u16(old(bytes)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta,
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
            dir_runs_non_overlapping(runs@, limit as int),
            forall|j: int| 0 <= j < runs.len() && delta != 0 && (#[trigger] runs@[j]).count > 0 ==>
                (if runs@[j].is_u16 {
                    -(u16::MAX as int) <= delta <= NARROW_PAYLOAD_LIMIT as int
                } else {
                    -(u32::MAX as int) <= delta <= u32::MAX
                })
                && dir_run_admissible(before, runs@[j], delta as int),
            forall|p: int| 0 <= p < before.len()
                && (forall|r: int| 0 <= r < k ==> !#[trigger] in_dir_run(p, runs@[r]))
                ==> #[trigger] bytes@[p] == before[p],
            forall|r: int, j: int|
                0 <= r < k && !runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                    #[trigger] le_word(bytes@, runs@[r].offset as int + j * runs@[r].stride as int)
                        == le_word(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta,
            forall|r: int, j: int|
                0 <= r < k && runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                    #[trigger] le_u16(bytes@, runs@[r].offset as int + j * runs@[r].stride as int)
                        == le_u16(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta,
        decreases runs.len() - k,
    {
        let ghost pre_k = bytes@;
        let run = runs[k];
        proof {
            if delta != 0 && run.count > 0 {
                assert forall|p: int| run.offset as int <= p < dir_run_end(run)
                    implies #[trigger] pre_k[p] == before[p]
                by {
                    assert forall|r: int| 0 <= r < k implies !#[trigger] in_dir_run(p, runs@[r]) by {
                        if runs@[r].count > 0 {
                            assert(dir_run_end(runs@[r]) <= run.offset as int);
                        }
                    }
                }
                if run.is_u16 {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_u16(pre_k, run.offset as int + i * run.stride as int)
                            == le_u16(before, run.offset as int + i * run.stride as int)
                    by {
                        lemma_dir_run_word_bounds(run, limit as int, i);
                    }
                } else {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_word(pre_k, run.offset as int + i * run.stride as int)
                            == le_word(before, run.offset as int + i * run.stride as int)
                    by {
                        lemma_dir_run_word_bounds(run, limit as int, i);
                    }
                }
                assert(dir_run_admissible(pre_k, run, delta as int));
            }
        }
        patch_run_words(bytes, run, delta, limit);
        proof {
            assert forall|p: int| 0 <= p < before.len()
                && (forall|r: int| 0 <= r < k + 1 ==> !#[trigger] in_dir_run(p, runs@[r]))
                implies #[trigger] bytes@[p] == before[p]
            by {
                assert(!in_dir_run(p, run));
                assert(bytes@[p] == pre_k[p]);
            }
            assert forall|r: int, j: int|
                0 <= r < k + 1 && !runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                    #[trigger] le_word(bytes@, runs@[r].offset as int + j * runs@[r].stride as int)
                        == le_word(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta
            by {
                let at = runs@[r].offset as int + j * runs@[r].stride as int;
                if r < k {
                    lemma_dir_run_word_bounds(runs@[r], limit as int, j);
                    if run.count > 0 {
                        assert(dir_run_end(runs@[r]) <= run.offset as int);
                    }
                    assert(!in_dir_run(at, run));
                    assert(!in_dir_run(at + 1, run));
                    assert(!in_dir_run(at + 2, run));
                    assert(!in_dir_run(at + 3, run));
                    assert(le_word(bytes@, at) == le_word(pre_k, at));
                } else {
                    assert(r == k);
                    lemma_dir_run_word_bounds(run, limit as int, j);
                    assert forall|q: int| at <= q < at + 4 implies #[trigger] pre_k[q] == before[q] by {
                        assert forall|r0: int| 0 <= r0 < k implies !#[trigger] in_dir_run(q, runs@[r0]) by {
                            if runs@[r0].count > 0 {
                                assert(dir_run_end(runs@[r0]) <= run.offset as int);
                            }
                        }
                    }
                    assert(le_word(pre_k, at) == le_word(before, at));
                }
            }
            assert forall|r: int, j: int|
                0 <= r < k + 1 && runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                    #[trigger] le_u16(bytes@, runs@[r].offset as int + j * runs@[r].stride as int)
                        == le_u16(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta
            by {
                let at = runs@[r].offset as int + j * runs@[r].stride as int;
                if r < k {
                    lemma_dir_run_word_bounds(runs@[r], limit as int, j);
                    if run.count > 0 {
                        assert(dir_run_end(runs@[r]) <= run.offset as int);
                    }
                    assert(!in_dir_run(at, run));
                    assert(!in_dir_run(at + 1, run));
                    assert(le_u16(bytes@, at) == le_u16(pre_k, at));
                } else {
                    assert(r == k);
                    lemma_dir_run_word_bounds(run, limit as int, j);
                    assert forall|q: int| at <= q < at + 2 implies #[trigger] pre_k[q] == before[q] by {
                        assert forall|r0: int| 0 <= r0 < k implies !#[trigger] in_dir_run(q, runs@[r0]) by {
                            if runs@[r0].count > 0 {
                                assert(dir_run_end(runs@[r0]) <= run.offset as int);
                            }
                        }
                    }
                    assert(le_u16(pre_k, at) == le_u16(before, at));
                }
            }
        }
        k += 1;
    }
    proof {
        assert forall|p: int| 0 <= p < before.len() && !in_runs(p, runs@)
            implies #[trigger] bytes@[p] == before[p]
        by {
            assert forall|r: int| 0 <= r < runs.len() implies !#[trigger] in_dir_run(p, runs@[r]) by {};
        }
    }
}

/// Atomically validates and patches every directory run in `runs` in place by `delta`.
///
/// Calls [`preflight_dir_runs`] first so any validation failure leaves `buf` completely
/// unmodified (zero writes on `Err`), then applies the verified strided directory patcher
/// across all runs.
#[inline(never)]
pub fn patch_dir_runs(
    buf: &mut [u8],
    runs: &[DirRun],
    delta: i64,
    limit: u32,
) -> (out: Result<()>)
    ensures
        final(buf).len() == old(buf).len(),
        match out {
            Err(_) => final(buf)@ == old(buf)@,
            Ok(()) => {
                &&& limit as int <= old(buf).len()
                &&& dir_runs_non_overlapping(runs@, limit as int)
                &&& forall|p: int| 0 <= p < old(buf).len() && !in_runs(p, runs@)
                        ==> #[trigger] final(buf)@[p] == old(buf)@[p]
                &&& forall|r: int, j: int|
                        0 <= r < runs.len() && !runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                            #[trigger] le_word(final(buf)@, runs@[r].offset as int + j * runs@[r].stride as int)
                                == le_word(old(buf)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
                &&& forall|r: int, j: int|
                        0 <= r < runs.len() && runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                            #[trigger] le_u16(final(buf)@, runs@[r].offset as int + j * runs@[r].stride as int)
                                == le_u16(old(buf)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
            },
        },
    no_unwind
{
    match preflight_dir_runs(buf, runs, delta, limit, None) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    patch_runs_prefix(buf, runs, delta, limit);
    Ok(())
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn move_two_regions(
    var: &mut [u8],
    _dir_start: u32,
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
        _dir_start <= dir_end <= val_start <= val_end <= old_var_used <= old(var).len(),
        _dir_start <= dir_repl_end,
        dir_repl_end + (val_start - dir_end) <= val_repl_end,
        val_repl_end + (old_var_used - val_end) == _new_var_used <= old(var).len(),
    ensures
        final(var).len() == old(var).len(),
        final(var)@.subrange(0, _dir_start as int) == old(var)@.subrange(0, _dir_start as int),
        final(var)@.subrange(dir_repl_end as int, dir_repl_end as int + (val_start as int - dir_end as int))
            == old(var)@.subrange(dir_end as int, val_start as int),
        final(var)@.subrange(val_repl_end as int, _new_var_used as int)
            == old(var)@.subrange(val_end as int, old_var_used as int),
        forall|p: int| 0 <= p < old(var).len() && p >= old_var_used && p >= _new_var_used
            ==> #[trigger] final(var)@[p] == old(var)@[p],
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
            assert(var@.subrange(0, _dir_start as int) =~= before.subrange(0, _dir_start as int)) by {
                assert forall|i: int| 0 <= i < _dir_start implies
                    #[trigger] var@[i] == before[i]
                by {
                    assert(var@[i] == after_tail[i]);
                }
            }
            assert(var@.subrange(dir_repl_end as int, dir_repl_end as int + mid_len as int)
                =~= before.subrange(dir_end as int, val_start as int)) by {
                assert forall|i: int| 0 <= i < mid_len implies
                    #[trigger] var@[dir_repl_end as int + i] == before[dir_end as int + i]
                by {
                    assert(after_tail[dir_end as int + i] == before[dir_end as int + i]);
                }
            }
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
            assert(var@.subrange(0, _dir_start as int) =~= before.subrange(0, _dir_start as int)) by {
                assert forall|i: int| 0 <= i < _dir_start implies
                    #[trigger] var@[i] == before[i]
                by {
                    assert(after_mid[i] == before[i]);
                }
            }
            assert(var@.subrange(dir_repl_end as int, dir_repl_end as int + mid_len as int)
                =~= before.subrange(dir_end as int, val_start as int)) by {
                assert forall|i: int| 0 <= i < mid_len implies
                    #[trigger] var@[dir_repl_end as int + i] == before[dir_end as int + i]
                by {
                    assert(var@[dir_repl_end as int + i] == after_mid[dir_repl_end as int + i]);
                }
            }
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
/// Any `Err` preserves `*used_len` and every byte of `var` (zero writes on error).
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
                let delta = repl_len as int - (target.end as int - target.start as int);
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
                &&& forall|p: int| 0 <= p < target.start as int
                        && !in_runs(p, runs@) && !in_count_patch(p, count_patch)
                        ==> #[trigger] final(var)@[p] == old(var)@[p]
                &&& dir_runs_non_overlapping(runs@, target.start as int)
                &&& dir_runs_disjoint_from_count(runs@, count_patch)
                &&& forall|r: int, j: int|
                        0 <= r < runs.len() && !runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                            #[trigger] le_word(final(var)@, runs@[r].offset as int + j * runs@[r].stride as int)
                                == le_word(old(var)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
                &&& forall|r: int, j: int|
                        0 <= r < runs.len() && runs@[r].is_u16 && 0 <= j < runs@[r].count ==>
                            #[trigger] le_u16(final(var)@, runs@[r].offset as int + j * runs@[r].stride as int)
                                == le_u16(old(var)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
                &&& match count_patch {
                        Some(cp) => cp.offset as int + 4 <= target.start as int
                            && le_word(final(var)@, cp.offset as int) == cp.new_count as int,
                        None => true,
                    }
            },
        },
{
    hide(le_word);
    hide(le_u16);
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
        assert(after_move.subrange(0, target.start as int) =~= before.subrange(0, target.start as int));
        if delta != 0 {
            assert forall|r: int| 0 <= r < runs.len() && (#[trigger] runs@[r]).count > 0
                implies dir_run_admissible(after_move, runs@[r], delta as int)
            by {
                let run = runs@[r];
                if run.is_u16 {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_u16(after_move, run.offset as int + i * run.stride as int)
                            == le_u16(before, run.offset as int + i * run.stride as int)
                    by {
                        let at = run.offset as int + i * run.stride as int;
                        lemma_dir_run_word_bounds(run, target.start as int, i);
                        assert(after_move.subrange(0, target.start as int)[at]
                            == before.subrange(0, target.start as int)[at]);
                        assert(after_move.subrange(0, target.start as int)[at + 1]
                            == before.subrange(0, target.start as int)[at + 1]);
                        lemma_le_u16_bytes_eq(after_move, before, at);
                    }
                } else {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_word(after_move, run.offset as int + i * run.stride as int)
                            == le_word(before, run.offset as int + i * run.stride as int)
                    by {
                        let at = run.offset as int + i * run.stride as int;
                        lemma_dir_run_word_bounds(run, target.start as int, i);
                        assert(after_move.subrange(0, target.start as int)[at]
                            == before.subrange(0, target.start as int)[at]);
                        assert(after_move.subrange(0, target.start as int)[at + 1]
                            == before.subrange(0, target.start as int)[at + 1]);
                        assert(after_move.subrange(0, target.start as int)[at + 2]
                            == before.subrange(0, target.start as int)[at + 2]);
                        assert(after_move.subrange(0, target.start as int)[at + 3]
                            == before.subrange(0, target.start as int)[at + 3]);
                        lemma_le_word_bytes_eq(after_move, before, at);
                    }
                }
            }
        }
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

    // Apply ancestor directory runs & optional count patch (all strictly `< target.start`).
    patch_runs_prefix(var, runs, delta, target.start);
    let ghost after_runs = var@;
    if let Some(cp) = count_patch {
        let _ = write_u32(var, cp.offset, cp.new_count);
    }
    proof {
        assert(var@.subrange(repl_end as int, repl_end as int + suffix_len as int)
            =~= after_move.subrange(repl_end as int, repl_end as int + suffix_len as int)) by {
            assert forall|i: int| 0 <= i < suffix_len implies
                #[trigger] var@[repl_end as int + i] == after_move[repl_end as int + i]
            by {
                let p = repl_end as int + i;
                assert(!in_runs(p, runs@));
                assert(!in_count_patch(p, count_patch));
                assert(after_runs[p] == after_move[p]);
                assert(var@[p] == after_runs[p]);
            }
        }
        assert forall|p: int| 0 <= p < before.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == before[p]
        by {
            assert(!in_runs(p, runs@));
            assert(!in_count_patch(p, count_patch));
            assert(after_runs[p] == after_move[p]);
            assert(var@[p] == after_runs[p]);
        }
        assert forall|p: int| 0 <= p < target.start as int
            && !in_runs(p, runs@) && !in_count_patch(p, count_patch)
            implies #[trigger] var@[p] == before[p]
        by {
            assert(after_runs[p] == after_move[p]);
            assert(var@[p] == after_runs[p]);
        }
        assert forall|r: int, j: int|
            0 <= r < runs.len() && !runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                #[trigger] le_word(var@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_word(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta
        by {
            let run = runs@[r];
            let at = run.offset as int + j * run.stride as int;
            lemma_dir_run_word_bounds(run, target.start as int, j);
            assert(after_move.subrange(0, target.start as int)[at]
                == before.subrange(0, target.start as int)[at]);
            assert(after_move.subrange(0, target.start as int)[at + 1]
                == before.subrange(0, target.start as int)[at + 1]);
            assert(after_move.subrange(0, target.start as int)[at + 2]
                == before.subrange(0, target.start as int)[at + 2]);
            assert(after_move.subrange(0, target.start as int)[at + 3]
                == before.subrange(0, target.start as int)[at + 3]);
            lemma_le_word_bytes_eq(after_move, before, at);
            assert(le_word(after_runs, at) == le_word(after_move, at) + delta);
            assert(!in_count_patch(at, count_patch));
            assert(!in_count_patch(at + 1, count_patch));
            assert(!in_count_patch(at + 2, count_patch));
            assert(!in_count_patch(at + 3, count_patch));
            lemma_le_word_bytes_eq(var@, after_runs, at);
        }
        assert forall|r: int, j: int|
            0 <= r < runs.len() && runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                #[trigger] le_u16(var@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_u16(before, runs@[r].offset as int + j * runs@[r].stride as int) + delta
        by {
            let run = runs@[r];
            let at = run.offset as int + j * run.stride as int;
            lemma_dir_run_word_bounds(run, target.start as int, j);
            assert(after_move.subrange(0, target.start as int)[at]
                == before.subrange(0, target.start as int)[at]);
            assert(after_move.subrange(0, target.start as int)[at + 1]
                == before.subrange(0, target.start as int)[at + 1]);
            lemma_le_u16_bytes_eq(after_move, before, at);
            assert(le_u16(after_runs, at) == le_u16(after_move, at) + delta);
            assert(!in_count_patch(at, count_patch));
            assert(!in_count_patch(at + 1, count_patch));
            lemma_le_u16_bytes_eq(var@, after_runs, at);
        }
    }

    *used_len = new_used;
    Ok(Span { start: target.start, end: repl_end })
}

/// Atomically splices `replacement` over `target` inside the variable payload slice `var`,
/// shifting the suffix `[target.end .. old_var_used]`, updating optional `count_patch` and
/// ancestor `runs`, and publishing `*used_len`.
///
/// - **Zero writes on error (`no_unwind`):** Any error preserves `*used_len`
///   and every byte of `var`.
/// - **Validity preservation (exact replacement, shifted suffix, directory deltas & full frame):** On
///   `Ok`, `splice_region_post` holds for `old(var)@` and `final(var)@`, and `*used_len`
///   equals `fixed_base + new_var_used`.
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
                &&& *final(used_len) == new_used
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= new_used
                &&& splice_region_post(
                        old(var)@,
                        final(var)@,
                        old_var_used,
                        new_var_used,
                        target,
                        replacement@,
                        count_patch,
                        runs@,
                    )
            },
        },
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
        let delta = replacement@.len() - (target.end as int - target.start as int);
        assert(var@.subrange(slot.start as int, slot.end as int) =~= replacement@);
        assert(var@.subrange(slot.end as int, slot.end as int + suffix_len)
            =~= after_reserve.subrange(slot.end as int, slot.end as int + suffix_len));
        assert forall|p: int| 0 <= p < var.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
        assert forall|p: int| 0 <= p < target.start as int
            && !in_runs(p, runs@) && !in_count_patch(p, count_patch)
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
        assert forall|r: int, j: int|
            0 <= r < runs.len() && !runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                #[trigger] le_word(var@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_word(old(var)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
        by {
            let at = runs@[r].offset as int + j * runs@[r].stride as int;
            lemma_dir_run_word_bounds(runs@[r], target.start as int, j);
            assert(le_word(var@, at) == le_word(after_reserve, at));
        }
        assert forall|r: int, j: int|
            0 <= r < runs.len() && runs@[r].is_u16 && 0 <= j < runs@[r].count implies
                #[trigger] le_u16(var@, runs@[r].offset as int + j * runs@[r].stride as int)
                    == le_u16(old(var)@, runs@[r].offset as int + j * runs@[r].stride as int) + delta
        by {
            let at = runs@[r].offset as int + j * runs@[r].stride as int;
            lemma_dir_run_word_bounds(runs@[r], target.start as int, j);
            assert(le_u16(var@, at) == le_u16(after_reserve, at));
        }
        if let Some(cp) = count_patch {
            assert(le_word(var@, cp.offset as int) == le_word(after_reserve, cp.offset as int));
        }
    }
    Ok(*used_len)
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn patch_shifted_self_run(
    var: &mut [u8],
    _dir_start: u32,
    _dir_target_end: u32,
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
        _dir_target_end <= sr.offset,
        shifted_offset as int == dir_repl_end as int + (sr.offset as int - _dir_target_end as int),
        dir_run_within(shifted_dir_run(sr, _dir_target_end, dir_repl_end), val_dst as int),
        val_delta != 0 && sr.count > 0 ==>
            (if sr.is_u16 {
                -(u16::MAX as int) <= val_delta <= NARROW_PAYLOAD_LIMIT as int
            } else {
                -(u32::MAX as int) <= val_delta <= u32::MAX
            })
            && dir_run_admissible(
                old(var)@,
                shifted_dir_run(sr, _dir_target_end, dir_repl_end),
                val_delta as int,
            ),
    ensures
        final(var).len() == old(var).len(),
        forall|p: int| 0 <= p < dir_repl_end as int
            ==> #[trigger] final(var)@[p] == old(var)@[p],
        forall|p: int| val_dst as int <= p < old(var).len()
            ==> #[trigger] final(var)@[p] == old(var)@[p],
        forall|p: int| dir_repl_end as int <= p < val_dst as int
            && !in_dir_run(p, shifted_dir_run(sr, _dir_target_end, dir_repl_end))
            ==> #[trigger] final(var)@[p] == old(var)@[p],
        !sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
            #[trigger] le_word(final(var)@, shifted_offset as int + j * sr.stride as int)
                == le_word(old(var)@, shifted_offset as int + j * sr.stride as int) + val_delta,
        sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
            #[trigger] le_u16(final(var)@, shifted_offset as int + j * sr.stride as int)
                == le_u16(old(var)@, shifted_offset as int + j * sr.stride as int) + val_delta,
    no_unwind
{
    if val_delta == 0 || sr.count == 0 {
        return;
    }
    let ghost before = var@;
    let ghost shifted = shifted_dir_run(sr, _dir_target_end, dir_repl_end);
    let (_, mid_and_rest) = var.split_at_mut(dir_repl_end as usize);
    let rel_run = DirRun {
        offset: shifted_offset - dir_repl_end,
        count: sr.count,
        stride: sr.stride,
        payload_len: sr.payload_len,
        check_monotone: sr.check_monotone,
        is_u16: sr.is_u16,
    };
    proof {
        assert(mid_and_rest@ =~= before.subrange(dir_repl_end as int, before.len() as int));
        if rel_run.is_u16 {
            assert forall|i: int| 0 <= i < rel_run.count implies
                #[trigger] le_u16(mid_and_rest@, rel_run.offset as int + i * rel_run.stride as int)
                    == le_u16(before, shifted.offset as int + i * shifted.stride as int)
            by {
                lemma_dir_run_word_bounds(rel_run, (val_dst - dir_repl_end) as int, i);
                u16_subrange(
                    before,
                    dir_repl_end as int,
                    before.len() as int,
                    rel_run.offset as int + i * rel_run.stride as int,
                );
            }
        } else {
            assert forall|i: int| 0 <= i < rel_run.count implies
                #[trigger] le_word(mid_and_rest@, rel_run.offset as int + i * rel_run.stride as int)
                    == le_word(before, shifted.offset as int + i * shifted.stride as int)
            by {
                lemma_dir_run_word_bounds(rel_run, (val_dst - dir_repl_end) as int, i);
                word_subrange(
                    before,
                    dir_repl_end as int,
                    before.len() as int,
                    rel_run.offset as int + i * rel_run.stride as int,
                );
            }
        }
        assert(dir_run_admissible(mid_and_rest@, rel_run, val_delta as int));
    }
    patch_run_words(mid_and_rest, rel_run, val_delta, val_dst - dir_repl_end);
    proof {
        assert(var@.subrange(dir_repl_end as int, before.len() as int) =~= mid_and_rest@);
        assert forall|p: int| val_dst as int <= p < before.len()
            implies #[trigger] var@[p] == before[p]
        by {
            let rel_p = p - dir_repl_end as int;
            assert(!in_dir_run(rel_p, rel_run));
            assert(var@[p] == mid_and_rest@[rel_p]);
        }
        assert forall|p: int| dir_repl_end as int <= p < val_dst as int && !in_dir_run(p, shifted)
            implies #[trigger] var@[p] == before[p]
        by {
            let rel_p = p - dir_repl_end as int;
            assert(!in_dir_run(rel_p, rel_run));
            assert(var@[p] == mid_and_rest@[rel_p]);
        }
        if !sr.is_u16 {
            assert forall|j: int| 0 <= j < sr.count implies
                #[trigger] le_word(var@, shifted_offset as int + j * sr.stride as int)
                    == le_word(before, shifted_offset as int + j * sr.stride as int) + val_delta
            by {
                let rel_at = rel_run.offset as int + j * rel_run.stride as int;
                lemma_dir_run_word_bounds(rel_run, (val_dst - dir_repl_end) as int, j);
                word_subrange(var@, dir_repl_end as int, before.len() as int, rel_at);
                word_subrange(before, dir_repl_end as int, before.len() as int, rel_at);
            }
        } else {
            assert forall|j: int| 0 <= j < sr.count implies
                #[trigger] le_u16(var@, shifted_offset as int + j * sr.stride as int)
                    == le_u16(before, shifted_offset as int + j * sr.stride as int) + val_delta
            by {
                let rel_at = rel_run.offset as int + j * rel_run.stride as int;
                lemma_dir_run_word_bounds(rel_run, (val_dst - dir_repl_end) as int, j);
                u16_subrange(var@, dir_repl_end as int, before.len() as int, rel_at);
                u16_subrange(before, dir_repl_end as int, before.len() as int, rel_at);
            }
        }
    }
}

#[verifier::spinoff_prover]
#[allow(clippy::too_many_arguments)]
proof fn lemma_splice_indexed_runs_post(
    before: Seq<u8>,
    after_dir: Seq<u8>,
    after_self: Seq<u8>,
    after_anc: Seq<u8>,
    final_var: Seq<u8>,
    dir_target: Span,
    dir_repl_end: u32,
    val_target: Span,
    val_dst: u32,
    total_delta: i64,
    val_delta: i64,
    count_patch: Option<CountPatch>,
    ancestor_runs: Seq<DirRun>,
    self_dir_run: Option<DirRun>,
)
    requires
        after_dir.len() == before.len(),
        after_self.len() == before.len(),
        after_anc.len() == before.len(),
        final_var.len() == before.len(),
        dir_target.start <= dir_target.end <= val_target.start <= val_target.end <= before.len(),
        dir_target.start <= dir_repl_end <= val_dst <= before.len(),
        val_dst - dir_repl_end == val_target.start - dir_target.end,
        dir_runs_non_overlapping(ancestor_runs, dir_target.start as int),
        dir_runs_disjoint_from_count(ancestor_runs, count_patch),
        match count_patch {
            Some(cp) => cp.offset as int + 4 <= dir_target.start as int,
            None => true,
        },
        forall|p: int| 0 <= p < dir_target.start as int
            ==> #[trigger] after_self[p] == before[p],
        after_dir.subrange(dir_repl_end as int, val_dst as int)
            == before.subrange(dir_target.end as int, val_target.start as int),
        forall|p: int| dir_target.start as int <= p < before.len()
            ==> #[trigger] final_var[p] == after_self[p],
        forall|p: int| 0 <= p < before.len() && !in_count_patch(p, count_patch)
            ==> #[trigger] final_var[p] == after_anc[p],
        forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && !ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_word(after_anc, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                    == le_word(after_self, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta,
        forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_u16(after_anc, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                    == le_u16(after_self, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta,
        match self_dir_run {
            None => after_self == after_dir,
            Some(sr) => {
                let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end);
                &&& dir_target.end <= sr.offset <= val_target.start
                &&& dir_run_within(sr, val_target.start as int)
                &&& forall|p: int| dir_repl_end as int <= p < val_dst as int && !in_dir_run(p, shifted)
                        ==> #[trigger] after_self[p] == after_dir[p]
                &&& (!sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_word(after_self, shifted.offset as int + j * sr.stride as int)
                            == le_word(after_dir, shifted.offset as int + j * sr.stride as int) + val_delta)
                &&& (sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_u16(after_self, shifted.offset as int + j * sr.stride as int)
                            == le_u16(after_dir, shifted.offset as int + j * sr.stride as int) + val_delta)
            },
        },
    ensures
        forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && !ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_word(final_var, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                    == le_word(before, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta,
        forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count ==>
                #[trigger] le_u16(final_var, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                    == le_u16(before, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta,
        match self_dir_run {
            None => final_var.subrange(dir_repl_end as int, val_dst as int)
                == before.subrange(dir_target.end as int, val_target.start as int),
            Some(sr) => {
                let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end);
                &&& forall|p: int| dir_repl_end as int <= p < val_dst as int && !in_dir_run(p, shifted)
                        ==> #[trigger] final_var[p] == before[dir_target.end as int + (p - dir_repl_end as int)]
                &&& (!sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_word(final_var, shifted.offset as int + j * sr.stride as int)
                            == le_word(before, sr.offset as int + j * sr.stride as int) + val_delta)
                &&& (sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                        #[trigger] le_u16(final_var, shifted.offset as int + j * sr.stride as int)
                            == le_u16(before, sr.offset as int + j * sr.stride as int) + val_delta)
            },
        },
{
    hide(le_word);
    hide(le_u16);
    assert forall|r: int, j: int|
        0 <= r < ancestor_runs.len() && !ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count implies
            #[trigger] le_word(final_var, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                == le_word(before, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta
    by {
        let run = ancestor_runs[r];
        let at = run.offset as int + j * run.stride as int;
        lemma_dir_run_word_bounds(run, dir_target.start as int, j);
        lemma_le_word_bytes_eq(after_self, before, at);
        assert(le_word(after_anc, at) == le_word(after_self, at) + total_delta);
        assert(!in_count_patch(at, count_patch));
        assert(!in_count_patch(at + 1, count_patch));
        assert(!in_count_patch(at + 2, count_patch));
        assert(!in_count_patch(at + 3, count_patch));
        lemma_le_word_bytes_eq(final_var, after_anc, at);
    }
    assert forall|r: int, j: int|
        0 <= r < ancestor_runs.len() && ancestor_runs[r].is_u16 && 0 <= j < ancestor_runs[r].count implies
            #[trigger] le_u16(final_var, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int)
                == le_u16(before, ancestor_runs[r].offset as int + j * ancestor_runs[r].stride as int) + total_delta
    by {
        let run = ancestor_runs[r];
        let at = run.offset as int + j * run.stride as int;
        lemma_dir_run_word_bounds(run, dir_target.start as int, j);
        lemma_le_u16_bytes_eq(after_self, before, at);
        assert(le_u16(after_anc, at) == le_u16(after_self, at) + total_delta);
        assert(!in_count_patch(at, count_patch));
        assert(!in_count_patch(at + 1, count_patch));
        lemma_le_u16_bytes_eq(final_var, after_anc, at);
    }
    match self_dir_run {
        None => {
            assert(final_var.subrange(dir_repl_end as int, val_dst as int)
                =~= before.subrange(dir_target.end as int, val_target.start as int)) by {
                assert forall|i: int| 0 <= i < val_dst - dir_repl_end implies
                    #[trigger] final_var[dir_repl_end as int + i] == before[dir_target.end as int + i]
                by {
                    let p = dir_repl_end as int + i;
                    assert(final_var[p] == after_self[p]);
                    assert(after_dir[p] == after_dir.subrange(dir_repl_end as int, val_dst as int)[i]);
                    assert(before[dir_target.end as int + i] == before.subrange(dir_target.end as int, val_target.start as int)[i]);
                }
            }
        },
        Some(sr) => {
            let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end);
            assert forall|p: int| dir_repl_end as int <= p < val_dst as int && !in_dir_run(p, shifted)
                implies #[trigger] final_var[p] == before[dir_target.end as int + (p - dir_repl_end as int)]
            by {
                let rel = p - dir_repl_end as int;
                assert(final_var[p] == after_self[p]);
                assert(after_self[p] == after_dir[p]);
                assert(after_dir[p] == after_dir.subrange(dir_repl_end as int, val_dst as int)[rel]);
                assert(before[dir_target.end as int + rel] == before.subrange(dir_target.end as int, val_target.start as int)[rel]);
            }
            if !sr.is_u16 {
                assert forall|j: int| 0 <= j < sr.count implies
                    #[trigger] le_word(final_var, shifted.offset as int + j * sr.stride as int)
                        == le_word(before, sr.offset as int + j * sr.stride as int) + val_delta
                by {
                    let new_at = shifted.offset as int + j * sr.stride as int;
                    let old_at = sr.offset as int + j * sr.stride as int;
                    lemma_dir_run_word_bounds(sr, val_target.start as int, j);
                    lemma_dir_run_word_bounds(shifted, val_dst as int, j);
                    let rel = (sr.offset as int - dir_target.end as int) + j * sr.stride as int;
                    word_subrange(after_dir, dir_repl_end as int, val_dst as int, rel);
                    word_subrange(before, dir_target.end as int, val_target.start as int, rel);
                    assert(le_word(after_dir, new_at) == le_word(before, old_at));
                    assert(le_word(after_self, new_at) == le_word(after_dir, new_at) + val_delta);
                    lemma_le_word_bytes_eq(final_var, after_self, new_at);
                }
            } else {
                assert forall|j: int| 0 <= j < sr.count implies
                    #[trigger] le_u16(final_var, shifted.offset as int + j * sr.stride as int)
                        == le_u16(before, sr.offset as int + j * sr.stride as int) + val_delta
                by {
                    let new_at = shifted.offset as int + j * sr.stride as int;
                    let old_at = sr.offset as int + j * sr.stride as int;
                    lemma_dir_run_word_bounds(sr, val_target.start as int, j);
                    lemma_dir_run_word_bounds(shifted, val_dst as int, j);
                    let rel = (sr.offset as int - dir_target.end as int) + j * sr.stride as int;
                    u16_subrange(after_dir, dir_repl_end as int, val_dst as int, rel);
                    u16_subrange(before, dir_target.end as int, val_target.start as int, rel);
                    assert(le_u16(after_dir, new_at) == le_u16(before, old_at));
                    assert(le_u16(after_self, new_at) == le_u16(after_dir, new_at) + val_delta);
                    lemma_le_u16_bytes_eq(final_var, after_self, new_at);
                }
            }
        },
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
#[verifier::spinoff_prover]
fn splice_indexed_apply(
    var: &mut [u8],
    old_var_used: u32,
    new_var_used: u32,
    dir_target: Span,
    dir_repl: &[u8],
    val_target: Span,
    val_repl_len: u32,
    val_delta: i64,
    total_delta: i64,
    count_patch: Option<CountPatch>,
    ancestor_runs: &[DirRun],
    self_dir_run: Option<DirRun>,
) -> (val_slot: Span)
    requires
        old(var).len() <= u32::MAX,
        dir_target.start <= dir_target.end <= val_target.start <= val_target.end <= old_var_used <= old(var).len(),
        dir_repl.len() <= u32::MAX,
        val_delta as int == val_repl_len as int - (val_target.end as int - val_target.start as int),
        total_delta as int == (dir_repl.len() as int - (dir_target.end as int - dir_target.start as int)) + val_delta as int,
        new_var_used as int == old_var_used as int + total_delta as int,
        new_var_used <= old(var).len(),
        match count_patch {
            Some(cp) => cp.offset as int + 4 <= dir_target.start as int,
            None => true,
        },
        dir_runs_non_overlapping(ancestor_runs@, dir_target.start as int),
        dir_runs_disjoint_from_count(ancestor_runs@, count_patch),
        forall|k: int| 0 <= k < ancestor_runs.len() ==>
            dir_run_within(#[trigger] ancestor_runs@[k], dir_target.start as int)
            && (total_delta != 0 && ancestor_runs@[k].count > 0 ==>
                (if ancestor_runs@[k].is_u16 {
                    -(u16::MAX as int) <= total_delta <= NARROW_PAYLOAD_LIMIT as int
                } else {
                    -(u32::MAX as int) <= total_delta <= u32::MAX
                })
                && dir_run_admissible(old(var)@, ancestor_runs@[k], total_delta as int)),
        match self_dir_run {
            None => true,
            Some(sr) => {
                &&& dir_target.end <= sr.offset <= val_target.start
                &&& dir_run_within(sr, val_target.start as int)
                &&& (val_delta != 0 && sr.count > 0 ==>
                    (if sr.is_u16 {
                        -(u16::MAX as int) <= val_delta <= NARROW_PAYLOAD_LIMIT as int
                    } else {
                        -(u32::MAX as int) <= val_delta <= u32::MAX
                    })
                    && dir_run_admissible(old(var)@, sr, val_delta as int))
            },
        },
    ensures
        final(var).len() == old(var).len(),
        ({
            let dir_repl_end = dir_target.start as int + dir_repl@.len();
            let mid_len = val_target.start as int - dir_target.end as int;
            let val_dst = dir_repl_end + mid_len;
            let val_repl_end = val_dst + val_repl_len as int;
            let tail_len = old_var_used as int - val_target.end as int;
            &&& val_slot == (Span { start: val_dst as u32, end: val_repl_end as u32 })
            &&& val_repl_end <= new_var_used as int
            &&& new_var_used as int == val_repl_end + tail_len
            &&& final(var)@.subrange(dir_target.start as int, dir_repl_end) == dir_repl@
            &&& final(var)@.subrange(val_repl_end, val_repl_end + tail_len)
                    == old(var)@.subrange(val_target.end as int, old_var_used as int)
            &&& forall|p: int| 0 <= p < old(var).len()
                    && p >= old_var_used && p >= new_var_used
                    ==> #[trigger] final(var)@[p] == old(var)@[p]
            &&& forall|p: int| 0 <= p < dir_target.start as int
                    && !in_runs(p, ancestor_runs@) && !in_count_patch(p, count_patch)
                    ==> #[trigger] final(var)@[p] == old(var)@[p]
            &&& forall|r: int, j: int|
                    0 <= r < ancestor_runs.len() && !ancestor_runs@[r].is_u16 && 0 <= j < ancestor_runs@[r].count ==>
                        #[trigger] le_word(
                            final(var)@,
                            ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                        ) == le_word(
                            old(var)@,
                            ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                        ) + total_delta
            &&& forall|r: int, j: int|
                    0 <= r < ancestor_runs.len() && ancestor_runs@[r].is_u16 && 0 <= j < ancestor_runs@[r].count ==>
                        #[trigger] le_u16(
                            final(var)@,
                            ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                        ) == le_u16(
                            old(var)@,
                            ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                        ) + total_delta
            &&& match count_patch {
                    Some(cp) => le_word(final(var)@, cp.offset as int) == cp.new_count as int,
                    None => true,
                }
            &&& match self_dir_run {
                    None => final(var)@.subrange(dir_repl_end, val_dst)
                        == old(var)@.subrange(dir_target.end as int, val_target.start as int),
                    Some(sr) => {
                        let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
                        &&& forall|p: int| dir_repl_end <= p < val_dst && !in_dir_run(p, shifted)
                                ==> #[trigger] final(var)@[p]
                                    == old(var)@[dir_target.end as int + (p - dir_repl_end)]
                        &&& (!sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                                #[trigger] le_word(
                                    final(var)@,
                                    shifted.offset as int + j * sr.stride as int,
                                ) == le_word(
                                    old(var)@,
                                    sr.offset as int + j * sr.stride as int,
                                ) + val_delta)
                        &&& (sr.is_u16 ==> forall|j: int| 0 <= j < sr.count ==>
                                #[trigger] le_u16(
                                    final(var)@,
                                    shifted.offset as int + j * sr.stride as int,
                                ) == le_u16(
                                    old(var)@,
                                    sr.offset as int + j * sr.stride as int,
                                ) + val_delta)
                    },
                }
        }),
{
    hide(le_word);
    hide(le_u16);
    let ghost before = var@;
    let dir_repl_len = dir_repl.len() as u32;
    let dir_repl_end = dir_target.start + dir_repl_len;
    let mid_len = val_target.start - dir_target.end;
    let val_dst = dir_repl_end + mid_len;
    let val_repl_end = val_dst + val_repl_len;

    move_two_regions(
        var,
        dir_target.start,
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
    let ghost after_dir = var@;
    proof {
        assert(after_dir.subrange(0, dir_target.start as int) =~= before.subrange(0, dir_target.start as int));
        assert(after_dir.subrange(dir_target.start as int, dir_repl_end as int) =~= dir_repl@);
        assert(after_dir.subrange(dir_repl_end as int, val_dst as int)
            =~= before.subrange(dir_target.end as int, val_target.start as int));
        assert(after_dir.subrange(val_repl_end as int, new_var_used as int)
            =~= before.subrange(val_target.end as int, old_var_used as int));
        assert forall|p: int| 0 <= p < before.len() && p >= old_var_used && p >= new_var_used
            implies #[trigger] after_dir[p] == before[p]
        by {
            assert(after_dir[p] == after_moves[p]);
        }
    }

    if let Some(sr) = self_dir_run {
        let shifted_offset = dir_repl_end + (sr.offset - dir_target.end);
        proof {
            let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end);
            assert(shifted.offset == shifted_offset);
            if val_delta != 0 && sr.count > 0 {
                if sr.is_u16 {
                    assert forall|i: int| 0 <= i < sr.count implies
                        #[trigger] le_u16(after_dir, shifted_offset as int + i * sr.stride as int)
                            == le_u16(before, sr.offset as int + i * sr.stride as int)
                    by {
                        lemma_dir_run_word_bounds(sr, val_target.start as int, i);
                        let rel = (sr.offset as int - dir_target.end as int) + i * sr.stride as int;
                        u16_subrange(after_dir, dir_repl_end as int, val_dst as int, rel);
                        u16_subrange(before, dir_target.end as int, val_target.start as int, rel);
                    }
                } else {
                    assert forall|i: int| 0 <= i < sr.count implies
                        #[trigger] le_word(after_dir, shifted_offset as int + i * sr.stride as int)
                            == le_word(before, sr.offset as int + i * sr.stride as int)
                    by {
                        lemma_dir_run_word_bounds(sr, val_target.start as int, i);
                        let rel = (sr.offset as int - dir_target.end as int) + i * sr.stride as int;
                        word_subrange(after_dir, dir_repl_end as int, val_dst as int, rel);
                        word_subrange(before, dir_target.end as int, val_target.start as int, rel);
                    }
                }
                assert(dir_run_admissible(after_dir, shifted, val_delta as int));
            }
        }
        patch_shifted_self_run(
            var,
            dir_target.start,
            dir_target.end,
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
    let ghost after_self = var@;
    proof {
        assert forall|i: int| 0 <= i < dir_target.start implies
            #[trigger] after_self[i] == before[i]
        by {
            assert(after_self[i] == after_dir[i]);
            assert(after_dir.subrange(0, dir_target.start as int)[i]
                == before.subrange(0, dir_target.start as int)[i]);
        }
        if total_delta != 0 {
            assert forall|r: int| 0 <= r < ancestor_runs.len() && (#[trigger] ancestor_runs@[r]).count > 0
                implies dir_run_admissible(after_self, ancestor_runs@[r], total_delta as int)
            by {
                let run = ancestor_runs@[r];
                if run.is_u16 {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_u16(after_self, run.offset as int + i * run.stride as int)
                            == le_u16(before, run.offset as int + i * run.stride as int)
                    by {
                        let at = run.offset as int + i * run.stride as int;
                        lemma_dir_run_word_bounds(run, dir_target.start as int, i);
                        lemma_le_u16_bytes_eq(after_self, before, at);
                    }
                } else {
                    assert forall|i: int| 0 <= i < run.count implies
                        #[trigger] le_word(after_self, run.offset as int + i * run.stride as int)
                            == le_word(before, run.offset as int + i * run.stride as int)
                    by {
                        let at = run.offset as int + i * run.stride as int;
                        lemma_dir_run_word_bounds(run, dir_target.start as int, i);
                        lemma_le_word_bytes_eq(after_self, before, at);
                    }
                }
            }
        }
    }

    // Patch ancestor directory runs & count word (all strictly `< dir_target.start`).
    patch_runs_prefix(var, ancestor_runs, total_delta, dir_target.start);
    let ghost after_anc = var@;
    if let Some(cp) = count_patch {
        let _ = write_u32(var, cp.offset, cp.new_count);
    }
    proof {
        assert forall|p: int| dir_target.start as int <= p < before.len()
            implies #[trigger] var@[p] == after_self[p]
        by {
            assert(!in_runs(p, ancestor_runs@));
            assert(!in_count_patch(p, count_patch));
            assert(after_anc[p] == after_self[p]);
            assert(var@[p] == after_anc[p]);
        }
        assert(var@.subrange(dir_target.start as int, dir_repl_end as int) =~= dir_repl@) by {
            assert forall|i: int| 0 <= i < dir_repl_len implies
                #[trigger] var@[dir_target.start as int + i] == dir_repl@[i]
            by {
                let p = dir_target.start as int + i;
                assert(var@[p] == after_self[p]);
                assert(after_self[p] == after_dir[p]);
                assert(after_dir.subrange(dir_target.start as int, dir_repl_end as int)[i]
                    == dir_repl@[i]);
            }
        }
        assert(var@.subrange(val_repl_end as int, new_var_used as int)
            =~= before.subrange(val_target.end as int, old_var_used as int)) by {
            assert forall|i: int| 0 <= i < old_var_used - val_target.end implies
                #[trigger] var@[val_repl_end as int + i] == before[val_target.end as int + i]
            by {
                let p = val_repl_end as int + i;
                assert(var@[p] == after_self[p]);
                assert(after_self[p] == after_dir[p]);
                assert(after_dir.subrange(val_repl_end as int, new_var_used as int)[i]
                    == before.subrange(val_target.end as int, old_var_used as int)[i]);
            }
        }
        assert forall|p: int| 0 <= p < before.len() && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == before[p]
        by {
            assert(var@[p] == after_self[p]);
            assert(after_self[p] == after_dir[p]);
        }
        assert forall|p: int| 0 <= p < dir_target.start as int
            && !in_runs(p, ancestor_runs@) && !in_count_patch(p, count_patch)
            implies #[trigger] var@[p] == before[p]
        by {
            assert(after_anc[p] == after_self[p]);
            assert(var@[p] == after_anc[p]);
        }
        lemma_splice_indexed_runs_post(
            before,
            after_dir,
            after_self,
            after_anc,
            var@,
            dir_target,
            dir_repl_end,
            val_target,
            val_dst,
            total_delta,
            val_delta,
            count_patch,
            ancestor_runs@,
            self_dir_run,
        );
    }

    Span { start: val_dst, end: val_repl_end }
}

/// Atomically splices BOTH a directory slot (`dir_target` -> `dir_repl`) and a payload slot
/// (`val_target` -> `val_repl`, with `dir_target.end <= val_target.start`) in one `no_unwind`
/// pass, as a verified core primitive for dual-region directory + payload updates.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
#[verifier::spinoff_prover]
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
                &&& *final(used_len) == new_used
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= new_used
                &&& splice_indexed_post(
                        old(var)@,
                        final(var)@,
                        old_var_used,
                        new_var_used,
                        dir_target,
                        dir_repl@,
                        val_target,
                        val_repl@,
                        count_patch,
                        ancestor_runs@,
                        self_dir_run,
                    )
            },
        },
{
    hide(le_word);
    hide(le_u16);
    // ---- Phase 1: Read-only admission & validation (ZERO writes) ----
    if val_repl.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, dir_target.start));
    }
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
    let val_repl_len = val_repl.len() as u32;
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
    let val_slot = splice_indexed_apply(
        var,
        old_var_used,
        new_var_used,
        dir_target,
        dir_repl,
        val_target,
        val_repl_len,
        val_delta,
        total_delta,
        count_patch,
        ancestor_runs,
        self_dir_run,
    );
    let ghost after_reserve = var@;
    if val_repl_len > 0 {
        let (_, tail) = var.split_at_mut(val_slot.start as usize);
        let (dst, _) = tail.split_at_mut(val_repl_len as usize);
        encode_bytes(val_repl, dst);
    }
    *used_len = new_used;
    proof {
        let dir_repl_end = dir_target.start as int + dir_repl@.len();
        let val_dst = val_slot.start as int;
        assert(var@.subrange(dir_target.start as int, dir_repl_end)
            =~= after_reserve.subrange(dir_target.start as int, dir_repl_end));
        assert(var@.subrange(val_slot.start as int, val_slot.end as int) =~= val_repl@);
        assert(var@.subrange(val_slot.end as int, new_var_used as int)
            =~= after_reserve.subrange(val_slot.end as int, new_var_used as int));
        assert forall|p: int| 0 <= p < var.len()
            && p >= old_var_used && p >= new_var_used
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
        assert forall|p: int| 0 <= p < dir_target.start as int
            && !in_runs(p, ancestor_runs@) && !in_count_patch(p, count_patch)
            implies #[trigger] var@[p] == old(var)@[p]
        by {
            assert(var@[p] == after_reserve[p]);
        }
        assert forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && !ancestor_runs@[r].is_u16 && 0 <= j < ancestor_runs@[r].count implies
                #[trigger] le_word(
                    var@,
                    ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                ) == le_word(
                    old(var)@,
                    ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                ) + total_delta
        by {
            let at = ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int;
            lemma_dir_run_word_bounds(ancestor_runs@[r], dir_target.start as int, j);
            lemma_le_word_bytes_eq(var@, after_reserve, at);
        }
        assert forall|r: int, j: int|
            0 <= r < ancestor_runs.len() && ancestor_runs@[r].is_u16 && 0 <= j < ancestor_runs@[r].count implies
                #[trigger] le_u16(
                    var@,
                    ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                ) == le_u16(
                    old(var)@,
                    ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int,
                ) + total_delta
        by {
            let at = ancestor_runs@[r].offset as int + j * ancestor_runs@[r].stride as int;
            lemma_dir_run_word_bounds(ancestor_runs@[r], dir_target.start as int, j);
            lemma_le_u16_bytes_eq(var@, after_reserve, at);
        }
        if let Some(cp) = count_patch {
            lemma_le_word_bytes_eq(var@, after_reserve, cp.offset as int);
        }
        match self_dir_run {
            None => {
                assert(var@.subrange(dir_repl_end, val_dst)
                    =~= after_reserve.subrange(dir_repl_end, val_dst));
            },
            Some(sr) => {
                let shifted = shifted_dir_run(sr, dir_target.end, dir_repl_end as u32);
                assert forall|p: int| dir_repl_end <= p < val_dst && !in_dir_run(p, shifted)
                    implies #[trigger] var@[p] == old(var)@[dir_target.end as int + (p - dir_repl_end)]
                by {
                    assert(var@[p] == after_reserve[p]);
                }
                if !sr.is_u16 {
                    assert forall|j: int| 0 <= j < sr.count implies
                        #[trigger] le_word(var@, shifted.offset as int + j * sr.stride as int)
                            == le_word(old(var)@, sr.offset as int + j * sr.stride as int) + val_delta
                    by {
                        let new_at = shifted.offset as int + j * sr.stride as int;
                        lemma_dir_run_word_bounds(shifted, val_dst, j);
                        lemma_le_word_bytes_eq(var@, after_reserve, new_at);
                    }
                } else {
                    assert forall|j: int| 0 <= j < sr.count implies
                        #[trigger] le_u16(var@, shifted.offset as int + j * sr.stride as int)
                            == le_u16(old(var)@, sr.offset as int + j * sr.stride as int) + val_delta
                    by {
                        let new_at = shifted.offset as int + j * sr.stride as int;
                        lemma_dir_run_word_bounds(shifted, val_dst, j);
                        lemma_le_u16_bytes_eq(var@, after_reserve, new_at);
                    }
                }
            },
        }
    }
    Ok(new_used)
}

} // verus!
