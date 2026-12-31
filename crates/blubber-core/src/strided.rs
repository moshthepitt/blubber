//! Verus-verified fixed-stride sorted & indexed collection primitives.
//!
//! Provides canonical wire-key binary search, strict order validation, unbounded-batch
//! wire-key compaction/merge, and stateless in-struct collection mutators for both
//! `blubber::collections` and generated `#[blubber::account(verus)]` methods.

#![cfg_attr(verus_only, allow(missing_docs))]
#![allow(clippy::question_mark, clippy::too_many_arguments)]

use core::cmp::Ordering;

use crate::chunked_list::{lookup_item, read_outer_header, DEFAULT_CHUNK_SIZE};
use crate::codec::{WireFixed, WireKey};
use crate::encode::encode_bytes;
use crate::error::{Error, ErrorKind, Result};
#[cfg(verus_only)]
use crate::map_ops::{entries_sorted, entry_key, entry_slice};
use crate::moves::move_bytes;
use crate::search::{compare_lex_bytes, subslice, Search};
#[cfg(verus_only)]
use crate::search::{lex_less, lex_transitive};
use crate::splice::{splice_region, splice_reserve, CountPatch, DirRun};
use crate::struct_dir::{rebase_splice_err, replace_var_field, struct_anc_run, var_field_span};
#[cfg(verus_only)]
use crate::utf8::utf8_valid;
use crate::utf8::validate_utf8;
use crate::words::{read_u32, Span};
use vstd::prelude::*;

verus! {

/// Validates a fixed-stride collection region `[count: u32 LE][count * stride bytes]`,
/// returning `count`.
#[inline]
pub fn strided_header_len(bytes: &[u8], stride: u32) -> (result: Result<u32>)
    ensures
        match result {
            Ok(count) => stride > 0
                && bytes@.len() >= 4
                && count as int * stride as int + 4 == bytes@.len(),
            Err(_) => true,
        },
    no_unwind
{
    if stride == 0 {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let count = match read_u32(bytes, 0) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let payload = match count.checked_mul(stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 0)),
    };
    let total = match payload.checked_add(4) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 0)),
    };
    if bytes.len() < total as usize {
        let off = if bytes.len() > u32::MAX as usize { u32::MAX } else { bytes.len() as u32 };
        return Err(Error::new(ErrorKind::Truncated, off));
    }
    if bytes.len() > total as usize {
        return Err(Error::new(ErrorKind::InvalidBoundary, total));
    }
    Ok(count)
}

/// Computes the region-relative byte span `[4 + index * stride, 4 + (index + 1) * stride)`
/// for element `index < count`.
#[inline(always)]
pub fn strided_entry_span(count: u32, stride: u32, index: u32) -> (result: Result<Span>)
    ensures
        match result {
            Ok(s) => stride > 0
                && index < count
                && s.start as int == 4 + index as int * stride as int
                && s.end as int == s.start as int + stride as int,
            Err(_) => true,
        },
    no_unwind
{
    if stride == 0 {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if index >= count {
        return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
    }
    let off = match index.checked_mul(stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let start = match off.checked_add(4) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let end = match start.checked_add(stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    Ok(Span { start, end })
}

/// Verus-verified binary search over `count` fixed-stride entries using canonical wire-key order.
///
/// When `entries_sorted(entries@, key_width, stride, count)` holds:
/// - `res.found` iff `target_key` matches `entry_key(..., res.index)`.
/// - All keys at `< res.index` are strictly less than `target_key`.
/// - All keys at `>= res.index` (if `!res.found`) or `> res.index` (if `res.found`) are strictly greater.
#[inline]
pub fn bsearch_strided(
    entries: &[u8],
    count: u32,
    key_width: u32,
    stride: u32,
    target_key: &[u8],
) -> (result: Search)
    requires
        0 < key_width <= stride,
        count as int * stride as int <= entries@.len(),
        target_key@.len() == key_width as int,
    ensures
        result.index <= count,
        result.found ==> result.index < count
            && entry_key(entries@, key_width as int, stride as int, result.index as int) == target_key@,
        entries_sorted(entries@, key_width as int, stride as int, count as int) ==> (
            (forall|i: int| 0 <= i < result.index as int ==>
                lex_less(#[trigger] entry_key(entries@, key_width as int, stride as int, i), target_key@))
            && (!result.found ==> forall|i: int| result.index as int <= i < count as int ==>
                lex_less(target_key@, #[trigger] entry_key(entries@, key_width as int, stride as int, i)))
            && (result.found ==> forall|i: int| result.index as int + 1 <= i < count as int ==>
                lex_less(target_key@, #[trigger] entry_key(entries@, key_width as int, stride as int, i)))
        ),
    no_unwind
{
    let mut lo: u32 = 0;
    let mut hi: u32 = count;
    let kw = key_width as usize;
    let st = stride as usize;
    while lo < hi
        invariant
            0 <= lo <= hi <= count,
            0 < key_width <= stride,
            kw == key_width as usize,
            st == stride as usize,
            count as int * stride as int <= entries@.len(),
            target_key@.len() == key_width as int,
            entries_sorted(entries@, key_width as int, stride as int, count as int) ==> (
                forall|i: int| 0 <= i < lo as int ==>
                    lex_less(#[trigger] entry_key(entries@, key_width as int, stride as int, i), target_key@)
            ),
            entries_sorted(entries@, key_width as int, stride as int, count as int) ==> (
                forall|i: int| hi as int <= i < count as int ==>
                    lex_less(target_key@, #[trigger] entry_key(entries@, key_width as int, stride as int, i))
            ),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        proof {
            assert(0 <= (mid as int) * (st as int)
                && (mid as int) * (st as int) + (kw as int) <= entries.len()
                && (mid as int) * (st as int) <= usize::MAX) by(nonlinear_arith)
                requires
                    0 <= mid < count,
                    0 < key_width <= stride,
                    kw == key_width as usize,
                    st == stride as usize,
                    count as int * stride as int <= entries.len(),
                    entries.len() <= usize::MAX;
        }
        let off = (mid as usize) * st;
        let mid_key = subslice(entries, off, kw);
        match compare_lex_bytes(mid_key, target_key) {
            Ordering::Less => {
                proof {
                    if entries_sorted(entries@, key_width as int, stride as int, count as int) {
                        assert(mid_key@ == entry_key(entries@, key_width as int, stride as int, mid as int));
                        assert forall|i: int| 0 <= i < (mid + 1) as int implies
                            lex_less(#[trigger] entry_key(entries@, key_width as int, stride as int, i), target_key@)
                        by {
                            if i < mid as int {
                                lex_transitive(
                                    entry_key(entries@, key_width as int, stride as int, i),
                                    entry_key(entries@, key_width as int, stride as int, mid as int),
                                    target_key@,
                                );
                            }
                        }
                    }
                }
                lo = mid + 1;
            },
            Ordering::Greater => {
                proof {
                    if entries_sorted(entries@, key_width as int, stride as int, count as int) {
                        assert(mid_key@ == entry_key(entries@, key_width as int, stride as int, mid as int));
                        assert forall|i: int| mid as int <= i < count as int implies
                            lex_less(target_key@, #[trigger] entry_key(entries@, key_width as int, stride as int, i))
                        by {
                            if i > mid as int {
                                lex_transitive(
                                    target_key@,
                                    entry_key(entries@, key_width as int, stride as int, mid as int),
                                    entry_key(entries@, key_width as int, stride as int, i),
                                );
                            }
                        }
                    }
                }
                hi = mid;
            },
            Ordering::Equal => {
                proof {
                    assert(mid_key@ == entry_key(entries@, key_width as int, stride as int, mid as int));
                    if entries_sorted(entries@, key_width as int, stride as int, count as int) {
                        assert forall|i: int| 0 <= i < mid as int implies
                            lex_less(#[trigger] entry_key(entries@, key_width as int, stride as int, i), target_key@)
                        by {
                            assert(lex_less(
                                entry_key(entries@, key_width as int, stride as int, i),
                                entry_key(entries@, key_width as int, stride as int, mid as int),
                            ));
                        }
                        assert forall|i: int| mid as int + 1 <= i < count as int implies
                            lex_less(target_key@, #[trigger] entry_key(entries@, key_width as int, stride as int, i))
                        by {
                            assert(lex_less(
                                entry_key(entries@, key_width as int, stride as int, mid as int),
                                entry_key(entries@, key_width as int, stride as int, i),
                            ));
                        }
                    }
                }
                return Search { index: mid, found: true };
            },
        }
    }
    Search { index: lo, found: false }
}

/// Validates that `count` fixed-stride entries have strictly ascending canonical wire keys.
///
/// Returns `DuplicateKey` or `UnsortedKeys` at the exact byte offset of the offending entry.
#[inline]
pub fn validate_strided_keys(
    entries: &[u8],
    count: u32,
    key_width: u32,
    stride: u32,
) -> (result: Result<()>)
    ensures
        result.is_ok() == (
            0 < key_width <= stride
            && count as int * stride as int <= u32::MAX
            && count as int * stride as int <= entries@.len()
            && entries_sorted(entries@, key_width as int, stride as int, count as int)
        ),
    no_unwind
{
    if key_width == 0 || stride == 0 || key_width > stride {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let total = match count.checked_mul(stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (total as usize) > entries.len() {
        return Err(Error::new(ErrorKind::Truncated, entries.len() as u32));
    }
    let kw = key_width as usize;
    let st = stride as usize;
    let mut i: u32 = 1;
    while i < count
        invariant
            1 <= i <= count || count == 0,
            0 < key_width <= stride,
            kw == key_width as usize,
            st == stride as usize,
            count as int * stride as int <= u32::MAX,
            count as int * stride as int <= entries@.len(),
            entries_sorted(entries@, key_width as int, stride as int, if count == 0 { 0 } else { i as int }),
        decreases if count > i { count - i } else { 0 },
    {
        proof {
            assert((i as int) * stride as int + key_width as int <= count as int * stride as int) by(nonlinear_arith)
                requires 1 <= i < count, 0 < key_width <= stride;
            assert(((i - 1) as int) * stride as int + key_width as int <= count as int * stride as int) by(nonlinear_arith)
                requires 1 <= i < count, 0 < key_width <= stride;
        }
        let prev_off = ((i - 1) as usize) * st;
        let cur_off = (i as usize) * st;
        let prev_k = subslice(entries, prev_off, kw);
        let cur_k = subslice(entries, cur_off, kw);
        match compare_lex_bytes(prev_k, cur_k) {
            Ordering::Less => {
                proof {
                    assert(prev_k@ == entry_key(entries@, key_width as int, stride as int, (i - 1) as int));
                    assert(cur_k@ == entry_key(entries@, key_width as int, stride as int, i as int));
                    assert forall|a: int, b: int| 0 <= a < b < (i + 1) as int implies
                        lex_less(
                            #[trigger] entry_key(entries@, key_width as int, stride as int, a),
                            #[trigger] entry_key(entries@, key_width as int, stride as int, b),
                        )
                    by {
                        if b == i as int && a < (i - 1) as int {
                            lex_transitive(
                                entry_key(entries@, key_width as int, stride as int, a),
                                entry_key(entries@, key_width as int, stride as int, (i - 1) as int),
                                entry_key(entries@, key_width as int, stride as int, i as int),
                            );
                        }
                    }
                }
            },
            Ordering::Equal => {
                proof {
                    assert(prev_k@ == entry_key(entries@, key_width as int, stride as int, (i - 1) as int));
                    assert(cur_k@ == entry_key(entries@, key_width as int, stride as int, i as int));
                    crate::search::lex_irreflexive(prev_k@, cur_k@);
                }
                return Err(Error::new(ErrorKind::DuplicateKey, i * stride));
            },
            Ordering::Greater => {
                proof {
                    assert(prev_k@ == entry_key(entries@, key_width as int, stride as int, (i - 1) as int));
                    assert(cur_k@ == entry_key(entries@, key_width as int, stride as int, i as int));
                    crate::search::lex_antisymmetric(prev_k@, cur_k@);
                }
                return Err(Error::new(ErrorKind::UnsortedKeys, i * stride));
            },
        }
        i += 1;
    }
    Ok(())
}

/// Checks that `next_key` is strictly greater than `prev_key` in canonical wire-key order.
#[inline(always)]
pub fn check_next_wire_key(prev_key: &[u8], next_key: &[u8]) -> (result: Result<()>)
    ensures
        result.is_ok() == lex_less(prev_key@, next_key@),
    no_unwind
{
    match compare_lex_bytes(prev_key, next_key) {
        Ordering::Less => Ok(()),
        Ordering::Equal => Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET)),
        Ordering::Greater => Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET)),
    }
}

/// Exact membership predicate: canonical wire key `k` appears in packed sorted key table
/// `keys[0 .. count * key_width]`.
pub open spec fn key_in_sorted_list(
    keys: Seq<u8>,
    key_width: int,
    count: int,
    k: Seq<u8>,
) -> bool {
    exists|j: int| 0 <= j < count && #[trigger] entry_key(keys, key_width, key_width, j) == k
}

/// Inner step helper for [`remove_sorted_wire_keys`]: advances `k_idx` through sorted `remove_keys`
/// to decide whether `target_key` appears in `remove_keys[k_idx .. remove_count]`.
#[inline(always)]
#[verifier::spinoff_prover]
fn advance_remove_cursor(
    target_key: &[u8],
    remove_keys: &[u8],
    remove_count: u32,
    key_width: u32,
    k_idx: &mut u32,
) -> (matched: bool)
    requires
        0 < key_width,
        target_key@.len() == key_width as int,
        *old(k_idx) <= remove_count,
        remove_count as int * key_width as int <= remove_keys@.len(),
        entries_sorted(remove_keys@, key_width as int, key_width as int, remove_count as int),
        forall|j: int| 0 <= j < *old(k_idx) as int ==>
            lex_less(#[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@),
    ensures
        *old(k_idx) <= *final(k_idx) <= remove_count,
        matched == key_in_sorted_list(remove_keys@, key_width as int, remove_count as int, target_key@),
        forall|j: int| 0 <= j < *final(k_idx) as int ==> (
            lex_less(#[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@)
            || entry_key(remove_keys@, key_width as int, key_width as int, j) == target_key@
        ),
        !matched ==> forall|j: int| 0 <= j < *final(k_idx) as int ==>
            lex_less(#[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@),
        (*final(k_idx) < remove_count && !matched) ==>
            lex_less(target_key@, entry_key(remove_keys@, key_width as int, key_width as int, *final(k_idx) as int)),
    no_unwind
{
    hide(lex_less);
    let kw = key_width as usize;
    let mut k = *k_idx;
    while k < remove_count
        invariant
            0 < key_width,
            kw == key_width as usize,
            target_key@.len() == key_width as int,
            *old(k_idx) <= k <= remove_count,
            remove_count as int * key_width as int <= remove_keys@.len(),
            entries_sorted(remove_keys@, key_width as int, key_width as int, remove_count as int),
            forall|j: int| 0 <= j < k as int ==>
                lex_less(#[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@),
        decreases remove_count - k,
    {
        proof {
            assert(0 <= (k as int) * (kw as int)
                && (k as int) * (kw as int) + (kw as int) <= remove_keys.len()
                && (k as int) * (kw as int) <= usize::MAX) by(nonlinear_arith)
                requires
                    0 <= k < remove_count,
                    kw == key_width as usize,
                    key_width > 0,
                    remove_count as int * key_width as int <= remove_keys.len(),
                    remove_keys.len() <= usize::MAX;
        }
        let rk = subslice(remove_keys, (k as usize) * kw, kw);
        proof {
            assert(rk@ =~= entry_key(remove_keys@, key_width as int, key_width as int, k as int));
        }
        match compare_lex_bytes(rk, target_key) {
            Ordering::Less => {
                k += 1;
            },
            Ordering::Equal => {
                let ghost witness = k as int;
                k += 1;
                *k_idx = k;
                proof {
                    assert(entry_key(remove_keys@, key_width as int, key_width as int, witness) == target_key@);
                }
                return true;
            },
            Ordering::Greater => {
                *k_idx = k;
                proof {
                    assert(!key_in_sorted_list(remove_keys@, key_width as int, remove_count as int, target_key@)) by {
                        if exists|j: int| 0 <= j < remove_count as int
                            && #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j) == target_key@
                        {
                            let j = choose|j: int| 0 <= j < remove_count as int
                                && #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j) == target_key@;
                            if j < k as int {
                                assert(lex_less(entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@));
                                reveal(lex_less);
                            } else if j == k as int {
                                reveal(lex_less);
                            } else {
                                lex_transitive(
                                    target_key@,
                                    entry_key(remove_keys@, key_width as int, key_width as int, k as int),
                                    entry_key(remove_keys@, key_width as int, key_width as int, j),
                                );
                                reveal(lex_less);
                            }
                        }
                    };
                }
                return false;
            },
        }
    }
    *k_idx = k;
    proof {
        assert(!key_in_sorted_list(remove_keys@, key_width as int, remove_count as int, target_key@)) by {
            if exists|j: int| 0 <= j < remove_count as int
                && #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j) == target_key@
            {
                let j = choose|j: int| 0 <= j < remove_count as int
                    && #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j) == target_key@;
                assert(lex_less(entry_key(remove_keys@, key_width as int, key_width as int, j), target_key@));
                reveal(lex_less);
            }
        };
    }
    false
}

/// Removes all entries whose canonical wire key appears in the strictly ascending `remove_keys`
/// buffer (`remove_count * key_width` packed wire keys) in a single `O(n + k)` pass.
///
/// Preflights all geometry, `entries` key order, and `remove_keys` strict ascending order
/// before writing a single byte (zero writes on error). Works for any `remove_count`
/// (no 64-entry cap!). Returns `Ok(matched_removed_count)` and proves exact set-difference
/// order-preserving subsequence semantics.
#[verifier::spinoff_prover]
pub fn remove_sorted_wire_keys(
    entries: &mut [u8],
    count: u32,
    key_width: u32,
    stride: u32,
    remove_keys: &[u8],
    remove_count: u32,
) -> (result: Result<u32>)
    ensures
        final(entries)@.len() == old(entries)@.len(),
        result.is_err() ==> final(entries)@ == old(entries)@,
        result.is_ok() ==> {
            let removed = result.unwrap();
            let new_count = count - removed;
            &&& 0 < key_width <= stride
            &&& removed <= count
            &&& count as int * stride as int <= old(entries)@.len()
            &&& entries_sorted(final(entries)@, key_width as int, stride as int, new_count as int)
            &&& (exists|kept: Seq<int>|
                kept.len() == new_count as int
                && (forall|j: int| 0 <= j < kept.len() ==>
                    0 <= #[trigger] kept[j] < count as int
                    && entry_slice(final(entries)@, stride as int, j) == entry_slice(old(entries)@, stride as int, kept[j])
                    && !key_in_sorted_list(
                        remove_keys@, key_width as int, remove_count as int,
                        entry_key(old(entries)@, key_width as int, stride as int, kept[j]),
                    ))
                && (forall|a: int, b: int| 0 <= a < b < kept.len() ==> kept[a] < kept[b])
                && (forall|r: int| 0 <= r < count as int ==> (
                    key_in_sorted_list(
                        remove_keys@, key_width as int, remove_count as int,
                        entry_key(old(entries)@, key_width as int, stride as int, r),
                    )
                    || exists|j: int| 0 <= j < kept.len() && kept[j] == r
                )))
            &&& forall|p: int| count as int * stride as int <= p < old(entries)@.len()
                ==> #[trigger] final(entries)@[p] == old(entries)@[p]
        },
{
    hide(lex_less);
    // Phase 1: Preflight geometry & strict ordering of BOTH `entries` and `remove_keys` (zero writes!).
    match validate_strided_keys(entries, count, key_width, stride) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match validate_strided_keys(remove_keys, remove_count, key_width, key_width) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    if count == 0 || remove_count == 0 {
        proof {
            let kept = Seq::new(count as nat, |i: int| i);
            assert(kept.len() == count as int);
            assert forall|j: int| 0 <= j < kept.len() implies
                0 <= #[trigger] kept[j] < count as int
                && entry_slice(entries@, stride as int, j) == entry_slice(old(entries)@, stride as int, kept[j])
                && !key_in_sorted_list(
                    remove_keys@, key_width as int, remove_count as int,
                    entry_key(old(entries)@, key_width as int, stride as int, kept[j]),
                )
            by {};
            assert forall|r: int| 0 <= r < count as int implies (
                key_in_sorted_list(
                    remove_keys@, key_width as int, remove_count as int,
                    entry_key(old(entries)@, key_width as int, stride as int, r),
                )
                || exists|j: int| 0 <= j < kept.len() && kept[j] == r
            ) by {
                assert(kept[r] == r);
            };
        }
        return Ok(0);
    }

    let kw = key_width as usize;
    let st = stride as usize;
    let ghost orig = entries@;
    let ghost mut kept_src: Seq<int> = Seq::empty();

    // Phase 2: Single-pass two-pointer compaction (zero stack limit, preserves strict sort order).
    let mut r_idx: u32 = 0; // read cursor in `entries`
    let mut w_idx: u32 = 0; // write cursor in `entries`
    let mut k_idx: u32 = 0; // cursor in `remove_keys`

    while r_idx < count
        invariant
            0 < key_width <= stride,
            kw == key_width as usize,
            st == stride as usize,
            0 <= w_idx <= r_idx <= count,
            0 <= k_idx <= remove_count,
            entries@.len() == orig.len(),
            count as int * stride as int <= u32::MAX,
            count as int * stride as int <= orig.len(),
            remove_count as int * key_width as int <= remove_keys@.len(),
            entries_sorted(orig, key_width as int, stride as int, count as int),
            entries_sorted(remove_keys@, key_width as int, key_width as int, remove_count as int),
            kept_src.len() == w_idx as int,
            forall|j: int| 0 <= j < w_idx as int ==>
                0 <= #[trigger] kept_src[j] < r_idx as int
                && !key_in_sorted_list(
                    remove_keys@, key_width as int, remove_count as int,
                    entry_key(orig, key_width as int, stride as int, kept_src[j]),
                ),
            forall|a: int, b: int| 0 <= a < b < w_idx as int ==> kept_src[a] < kept_src[b],
            forall|j: int| 0 <= j < w_idx as int ==>
                #[trigger] entry_slice(entries@, stride as int, j) == entry_slice(orig, stride as int, kept_src[j]),
            forall|r: int| 0 <= r < r_idx as int ==> (
                key_in_sorted_list(
                    remove_keys@, key_width as int, remove_count as int,
                    entry_key(orig, key_width as int, stride as int, r),
                )
                || exists|j: int| 0 <= j < w_idx as int && kept_src[j] == r
            ),
            r_idx < count ==> forall|j: int| 0 <= j < k_idx as int ==>
                lex_less(
                    #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j),
                    entry_key(orig, key_width as int, stride as int, r_idx as int),
                ),
            forall|p: int| r_idx as int * stride as int <= p < orig.len() ==>
                #[trigger] entries@[p] == orig[p],
        decreases count - r_idx,
    {
        proof {
            assert(0 <= (r_idx as int) * (st as int)
                && (r_idx as int) * (st as int) + (kw as int) <= entries.len()
                && (r_idx as int) * (st as int) + (st as int) <= count as int * stride as int
                && (r_idx as int) * (st as int) <= usize::MAX) by(nonlinear_arith)
                requires
                    0 <= r_idx < count,
                    0 < key_width <= stride,
                    kw == key_width as usize,
                    st == stride as usize,
                    count as int * stride as int <= orig.len(),
                    entries.len() == orig.len(),
                    entries.len() <= usize::MAX;
        }
        let matched = {
            let ek = subslice(entries, (r_idx as usize) * st, kw);
            proof {
                assert(ek@ =~= entry_key(orig, key_width as int, stride as int, r_idx as int));
            }
            advance_remove_cursor(ek, remove_keys, remove_count, key_width, &mut k_idx)
        };
        proof {
            if r_idx + 1 < count {
                assert forall|j: int| 0 <= j < k_idx as int implies
                    lex_less(
                        #[trigger] entry_key(remove_keys@, key_width as int, key_width as int, j),
                        entry_key(orig, key_width as int, stride as int, r_idx as int + 1),
                    )
                by {
                    let rk = entry_key(remove_keys@, key_width as int, key_width as int, j);
                    let cur_k = entry_key(orig, key_width as int, stride as int, r_idx as int);
                    let nxt_k = entry_key(orig, key_width as int, stride as int, r_idx as int + 1);
                    if rk != cur_k {
                        lex_transitive(rk, cur_k, nxt_k);
                    }
                };
            }
        }
        if !matched {
            let ghost before_step = entries@;
            if w_idx != r_idx {
                proof {
                    assert(0 <= (w_idx as int) * (stride as int) + (stride as int) <= (r_idx as int) * (stride as int)
                        && (r_idx as int) * (stride as int) + (stride as int) <= count as int * stride as int)
                    by(nonlinear_arith)
                        requires 0 <= w_idx < r_idx < count, stride > 0;
                }
                let src_start = r_idx * stride;
                let src_end = src_start + stride;
                let dst_start = w_idx * stride;
                match move_bytes(entries, Span { start: src_start, end: src_end }, dst_start) {
                    Ok(()) => {},
                    Err(e) => return Err(e),
                }
            }
            proof {
                assert(0 <= (w_idx as int) * (stride as int)
                    && (w_idx as int + 1) * (stride as int) == (w_idx as int) * (stride as int) + (stride as int)
                    && (w_idx as int + 1) * (stride as int) <= orig.len()) by(nonlinear_arith)
                    requires 0 <= w_idx <= r_idx < count, stride > 0, count as int * stride as int <= orig.len();
                assert(0 <= (r_idx as int) * (stride as int)
                    && (r_idx as int + 1) * (stride as int) == (r_idx as int) * (stride as int) + (stride as int)
                    && (r_idx as int + 1) * (stride as int) <= orig.len()) by(nonlinear_arith)
                    requires 0 <= r_idx < count, stride > 0, count as int * stride as int <= orig.len();
                let ghost new_kept = kept_src.push(r_idx as int);
                assert(entry_slice(entries@, stride as int, w_idx as int)
                    =~= entry_slice(orig, stride as int, r_idx as int)) by {
                    let dst_s = entry_slice(entries@, stride as int, w_idx as int);
                    let src_s = entry_slice(orig, stride as int, r_idx as int);
                    assert forall|q: int| 0 <= q < stride as int implies
                        #[trigger] dst_s[q] == src_s[q]
                    by {
                        let d = (w_idx as int) * (stride as int);
                        let s = (r_idx as int) * (stride as int);
                        assert(before_step[s + q] == orig[s + q]);
                        if w_idx == r_idx {
                            assert(entries@ == before_step);
                        } else {
                            assert(entries@[d + q] == before_step[s + q]);
                        }
                    }
                }
                assert forall|j: int| 0 <= j < w_idx as int implies
                    #[trigger] entry_slice(entries@, stride as int, j) == entry_slice(orig, stride as int, new_kept[j])
                by {
                    assert(0 <= j * stride as int
                        && (j + 1) * stride as int == j * stride as int + stride as int
                        && (j + 1) * stride as int <= w_idx as int * stride as int
                        && w_idx as int * stride as int <= orig.len()) by(nonlinear_arith)
                        requires 0 <= j < w_idx <= count, stride > 0, count as int * stride as int <= orig.len();
                    let a_s = entry_slice(entries@, stride as int, j);
                    let b_s = entry_slice(before_step, stride as int, j);
                    assert forall|q: int| 0 <= q < stride as int implies #[trigger] a_s[q] == b_s[q] by {
                        let p = j * stride as int + q;
                        assert(p < w_idx as int * stride as int);
                        assert(entries@[p] == before_step[p]);
                    }
                    assert(a_s =~= b_s);
                }
                assert forall|p: int| (r_idx as int + 1) * stride as int <= p < orig.len() implies
                    #[trigger] entries@[p] == orig[p]
                by {
                    assert(r_idx as int * stride as int <= (r_idx as int + 1) * stride as int
                        && w_idx as int * stride as int + stride as int <= (r_idx as int + 1) * stride as int) by(nonlinear_arith)
                        requires 0 <= w_idx <= r_idx, stride > 0;
                    assert(entries@[p] == before_step[p]);
                }
                assert forall|r: int| 0 <= r < (r_idx as int + 1) implies (
                    key_in_sorted_list(
                        remove_keys@, key_width as int, remove_count as int,
                        entry_key(orig, key_width as int, stride as int, r),
                    )
                    || exists|j: int| 0 <= j < (w_idx as int + 1) && new_kept[j] == r
                ) by {
                    if r == r_idx as int {
                        assert(new_kept[w_idx as int] == r);
                    } else if !key_in_sorted_list(
                        remove_keys@, key_width as int, remove_count as int,
                        entry_key(orig, key_width as int, stride as int, r),
                    ) {
                        let j = choose|j: int| 0 <= j < w_idx as int && kept_src[j] == r;
                        assert(new_kept[j] == r);
                    }
                };
                kept_src = new_kept;
            }
            w_idx += 1;
        } else {
            proof {
                assert(r_idx as int * stride as int <= (r_idx as int + 1) * stride as int) by(nonlinear_arith)
                    requires stride > 0;
            }
        }
        r_idx += 1;
    }

    proof {
        assert forall|a: int, b: int| 0 <= a < b < w_idx as int implies
            lex_less(
                #[trigger] entry_key(entries@, key_width as int, stride as int, a),
                #[trigger] entry_key(entries@, key_width as int, stride as int, b),
            )
        by {
            assert(0 <= a * stride as int
                && (a + 1) * stride as int == a * stride as int + stride as int
                && (a + 1) * stride as int <= orig.len()) by(nonlinear_arith)
                requires 0 <= a < w_idx <= count, stride > 0, count as int * stride as int <= orig.len();
            assert(0 <= b * stride as int
                && (b + 1) * stride as int == b * stride as int + stride as int
                && (b + 1) * stride as int <= orig.len()) by(nonlinear_arith)
                requires 0 <= b < w_idx <= count, stride > 0, count as int * stride as int <= orig.len();
            assert(0 <= kept_src[a] * stride as int
                && (kept_src[a] + 1) * stride as int == kept_src[a] * stride as int + stride as int
                && (kept_src[a] + 1) * stride as int <= orig.len()) by(nonlinear_arith)
                requires 0 <= kept_src[a] < count, stride > 0, count as int * stride as int <= orig.len();
            assert(0 <= kept_src[b] * stride as int
                && (kept_src[b] + 1) * stride as int == kept_src[b] * stride as int + stride as int
                && (kept_src[b] + 1) * stride as int <= orig.len()) by(nonlinear_arith)
                requires 0 <= kept_src[b] < count, stride > 0, count as int * stride as int <= orig.len();
            assert(entry_slice(entries@, stride as int, a) == entry_slice(orig, stride as int, kept_src[a]));
            assert(entry_slice(entries@, stride as int, b) == entry_slice(orig, stride as int, kept_src[b]));
            assert(entry_key(entries@, key_width as int, stride as int, a)
                =~= entry_slice(entries@, stride as int, a).subrange(0, key_width as int));
            assert(entry_key(entries@, key_width as int, stride as int, b)
                =~= entry_slice(entries@, stride as int, b).subrange(0, key_width as int));
            assert(entry_key(orig, key_width as int, stride as int, kept_src[a])
                =~= entry_slice(orig, stride as int, kept_src[a]).subrange(0, key_width as int));
            assert(entry_key(orig, key_width as int, stride as int, kept_src[b])
                =~= entry_slice(orig, stride as int, kept_src[b]).subrange(0, key_width as int));
            assert(kept_src[a] < kept_src[b]);
        };
        assert(kept_src.len() == (count - (count - w_idx)) as int);
    }
    Ok(count - w_idx)
}

/// Inserts or updates a fixed-stride map/set entry (`entry.len() == stride`, leading `key_width`
/// bytes = canonical wire key) directly inside a struct account buffer at variable field `ord`.
///
/// Returns `Ok((new_used_len, inserted_new))` where `inserted_new == true` on insert and `false` on update.
/// Zero writes on any error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_upsert_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key_width: u32,
    stride: u32,
    entry: &[u8],
) -> (result: Result<(u32, bool)>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, inserted)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!inserted ==> next_used == *old(used_len))
                &&& (inserted ==> next_used as int == *old(used_len) as int + stride as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if key_width == 0 || stride == 0 || key_width > stride || entry.len() != stride as usize {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let field_len = (field_span.end - field_span.start) as usize;
    let count = {
        let field_slice = subslice(var, field_span.start as usize, field_len);
        match strided_header_len(field_slice, stride) {
            Ok(c) => c,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    let key = subslice(entry, 0, key_width as usize);
    let search = {
        let entries_slice = subslice(var, (field_span.start + 4) as usize, field_len - 4);
        bsearch_strided(entries_slice, count, key_width, stride, key)
    };
    if search.found {
        proof {
            assert(search.index as int * stride as int + stride as int <= count as int * stride as int) by(nonlinear_arith)
                requires 0 <= search.index < count, stride > 0;
        }
        let slot_off = field_span.start + 4 + search.index * stride;
        let (_, tail) = var.split_at_mut(slot_off as usize);
        let (dst, _) = tail.split_at_mut(stride as usize);
        encode_bytes(entry, dst);
        return Ok((*used_len, false));
    }
    let new_count = match count.checked_add(1) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, fixed_base + field_span.start)),
    };
    proof {
        assert(search.index as int * stride as int <= count as int * stride as int) by(nonlinear_arith)
            requires 0 <= search.index <= count, stride > 0;
    }
    let ins_off = field_span.start + 4 + search.index * stride;
    let cp = Some(CountPatch {
        offset: field_span.start,
        new_count,
    });
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let res = match run_opt {
        Some(run) => {
            let runs = [run];
            splice_region(
                used_len,
                fixed_base,
                var,
                Span { start: ins_off, end: ins_off },
                entry,
                cp,
                &runs,
            )
        },
        None => {
            let runs: [DirRun; 0] = [];
            splice_region(
                used_len,
                fixed_base,
                var,
                Span { start: ins_off, end: ins_off },
                entry,
                cp,
                &runs,
            )
        },
    };
    match res {
        Ok(next_used) => Ok((next_used, true)),
        Err(e) => Err(rebase_splice_err(e, fixed_base)),
    }
}

/// Removes a fixed-stride map/set entry matching canonical wire `key` directly inside a struct
/// account buffer at variable field `ord`.
///
/// Returns `Ok((new_used_len, removed))` where `removed == false` if the key was absent.
/// Zero writes on any error or miss; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_remove_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key_width: u32,
    stride: u32,
    key: &[u8],
) -> (result: Result<(u32, bool)>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, removed)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!removed ==> next_used == *old(used_len) && final(bytes)@ == old(bytes)@)
                &&& (removed ==> next_used as int == *old(used_len) as int - stride as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if key_width == 0 || stride == 0 || key_width > stride || key.len() != key_width as usize {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let field_len = (field_span.end - field_span.start) as usize;
    let count = {
        let field_slice = subslice(var, field_span.start as usize, field_len);
        match strided_header_len(field_slice, stride) {
            Ok(c) => c,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    let search = {
        let entries_slice = subslice(var, (field_span.start + 4) as usize, field_len - 4);
        bsearch_strided(entries_slice, count, key_width, stride, key)
    };
    if !search.found {
        return Ok((*used_len, false));
    }
    proof {
        assert(search.index as int * stride as int + stride as int <= count as int * stride as int) by(nonlinear_arith)
            requires 0 <= search.index < count, stride > 0;
    }
    let rem_start = field_span.start + 4 + search.index * stride;
    let rem_end = rem_start + stride;
    let cp = Some(CountPatch {
        offset: field_span.start,
        new_count: count - 1,
    });
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let res = match run_opt {
        Some(run) => {
            let runs = [run];
            splice_reserve(
                used_len,
                fixed_base,
                var,
                Span { start: rem_start, end: rem_end },
                0,
                cp,
                &runs,
            )
        },
        None => {
            let runs: [DirRun; 0] = [];
            splice_reserve(
                used_len,
                fixed_base,
                var,
                Span { start: rem_start, end: rem_end },
                0,
                cp,
                &runs,
            )
        },
    };
    match res {
        Ok(_) => Ok((*used_len, true)),
        Err(e) => Err(rebase_splice_err(e, fixed_base)),
    }
}

/// Appends one fixed-stride element (`elem.len() == stride`) to a fixed-stride `List` field
/// at variable ordinal `ord` inside a struct account buffer. Zero writes on error.
#[inline]
pub fn strided_push_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    stride: u32,
    elem: &[u8],
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok(next_used) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& next_used as int == *old(used_len) as int + stride as int
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    if stride == 0 || elem.len() != stride as usize {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || *used_len < fixed_base || (*used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = *used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let field_len = (field_span.end - field_span.start) as usize;
    let count = {
        let field_slice = subslice(var, field_span.start as usize, field_len);
        match strided_header_len(field_slice, stride) {
            Ok(c) => c,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    let new_count = match count.checked_add(1) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, fixed_base + field_span.start)),
    };
    let cp = Some(CountPatch {
        offset: field_span.start,
        new_count,
    });
    let run_opt = match struct_anc_run(0, ord, var_count, var_used) {
        Ok(r) => r,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let res = match run_opt {
        Some(run) => {
            let runs = [run];
            splice_region(
                used_len,
                fixed_base,
                var,
                Span { start: field_span.end, end: field_span.end },
                elem,
                cp,
                &runs,
            )
        },
        None => {
            let runs: [DirRun; 0] = [];
            splice_region(
                used_len,
                fixed_base,
                var,
                Span { start: field_span.end, end: field_span.end },
                elem,
                cp,
                &runs,
            )
        },
    };
    match res {
        Ok(next_used) => Ok(next_used),
        Err(e) => Err(rebase_splice_err(e, fixed_base)),
    }
}

/// Overwrites element `index` of a fixed-stride `List` field at variable ordinal `ord` in place.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` and all other bytes are 100% untouched.
#[inline]
pub fn strided_set_in_struct(
    bytes: &mut [u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    stride: u32,
    index: u32,
    elem: &[u8],
) -> (result: Result<()>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        result.is_err() ==> final(bytes)@ == old(bytes)@,
        result.is_ok() ==> {
            let old_var = old(bytes)@.subrange(fixed_base as int, old(bytes)@.len() as int);
            let fspan = crate::struct_dir::spec_var_field_span(old_var, var_count, (used_len - fixed_base) as int, ord);
            let abs_off = fixed_base as int + fspan.start as int + 4 + (index as int) * (stride as int);
            &&& stride > 0
            &&& elem@.len() == stride as int
            &&& fixed_base as int <= abs_off
            &&& abs_off + stride as int <= used_len as int
            &&& final(bytes)@.subrange(abs_off, abs_off + stride as int) == elem@
            &&& forall|i: int| 0 <= i < old(bytes)@.len() && !(abs_off <= i < abs_off + stride as int)
                ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
        },
    no_unwind
{
    if stride == 0 || elem.len() != stride as usize {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    if (fixed_base as usize) > bytes.len() || used_len < fixed_base || (used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = used_len - fixed_base;
    let (_, var) = bytes.split_at_mut(fixed_base as usize);
    let field_span = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    let field_len = (field_span.end - field_span.start) as usize;
    let count = {
        let field_slice = subslice(var, field_span.start as usize, field_len);
        match strided_header_len(field_slice, stride) {
            Ok(c) => c,
            Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
        }
    };
    let rel_slot = match strided_entry_span(count, stride, index) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base + field_span.start)),
    };
    proof {
        assert(rel_slot.end as int <= field_len as int) by(nonlinear_arith)
            requires
                0 <= index < count,
                stride > 0,
                rel_slot.start as int == 4 + index as int * stride as int,
                rel_slot.end as int == rel_slot.start as int + stride as int,
                count as int * stride as int + 4 == field_len as int;
    }
    let abs_in_var = field_span.start + rel_slot.start;
    let (_, tail) = var.split_at_mut(abs_in_var as usize);
    let (dst, _) = tail.split_at_mut(stride as usize);
    encode_bytes(elem, dst);
    Ok(())
}

/// Maximum stack-encoded fixed entry width (`<= 512 B`) for stateless Verus collection helpers.
pub const MAX_VERUS_ENTRY_BYTES: usize = 512;

/// Resolves the account-relative byte span `[start, end)` of variable field `ord` inside a struct.
#[inline]
pub fn var_field_span_in_struct(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
) -> (result: Result<Span>)
    ensures
        match result {
            Ok(s) => {
                let var = bytes@.subrange(fixed_base as int, bytes@.len() as int);
                let rel = crate::struct_dir::spec_var_field_span(var, var_count, (used_len - fixed_base) as int, ord);
                &&& var_count >= 1 && ord < var_count
                &&& fixed_base <= s.start && s.start <= s.end && s.end <= used_len && (used_len as usize) <= bytes@.len()
                &&& s.start as int == fixed_base as int + rel.start as int
                &&& s.end as int == fixed_base as int + rel.end as int
            },
            Err(_) => true,
        },
    no_unwind
{
    if (fixed_base as usize) > bytes.len() || used_len < fixed_base || (used_len as usize) > bytes.len() {
        return Err(Error::new(ErrorKind::UsedLength, Error::NO_OFFSET));
    }
    let var_used = used_len - fixed_base;
    let var = subslice(bytes, fixed_base as usize, bytes.len() - fixed_base as usize);
    let rel = match var_field_span(var, var_count, var_used, ord) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(fixed_base)),
    };
    Ok(Span {
        start: fixed_base + rel.start,
        end: fixed_base + rel.end,
    })
}

/// Returns the item count of a fixed-stride collection (`List`, `Map`, or `Set`) at variable field `ord`.
#[inline]
pub fn strided_field_len_in_struct(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    stride: u32,
) -> (result: Result<u32>)
    ensures
        match result {
            Ok(count) => {
                let var = bytes@.subrange(fixed_base as int, bytes@.len() as int);
                let sp = crate::struct_dir::spec_var_field_span(var, var_count, (used_len - fixed_base) as int, ord);
                &&& stride > 0
                &&& fixed_base <= used_len && (used_len as usize) <= bytes@.len()
                &&& count as int * stride as int + 4 == sp.end as int - sp.start as int
            },
            Err(_) => true,
        },
    no_unwind
{
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field = subslice(bytes, sp.start as usize, (sp.end - sp.start) as usize);
    match strided_header_len(field, stride) {
        Ok(c) => Ok(c),
        Err(e) => Err(e.rebase(sp.start)),
    }
}

/// Decodes element `index` of a fixed-stride `List<T>` at variable field `ord`.
#[inline]
pub fn strided_list_get_in_struct<T: WireFixed>(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    index: u32,
) -> (result: Result<T>)
    requires
        T::spec_size() <= u32::MAX,
    ensures
        match result {
            Ok(v) => {
                let var = bytes@.subrange(fixed_base as int, bytes@.len() as int);
                let sp = crate::struct_dir::spec_var_field_span(var, var_count, (used_len - fixed_base) as int, ord);
                let abs_off = fixed_base as int + sp.start as int + 4 + (index as int) * (T::spec_size() as int);
                &&& fixed_base <= used_len && (used_len as usize) <= bytes@.len()
                &&& fixed_base as int <= abs_off
                &&& abs_off + T::spec_size() as int <= used_len as int
                &&& T::spec_valid_bytes(bytes@.subrange(abs_off, abs_off + T::spec_size() as int))
                &&& v == T::spec_decode(bytes@.subrange(abs_off, abs_off + T::spec_size() as int))
            },
            Err(_) => true,
        },
    no_unwind
{
    let stride = T::wire_size();
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field_len = (sp.end - sp.start) as usize;
    let field = subslice(bytes, sp.start as usize, field_len);
    let count = match strided_header_len(field, stride) {
        Ok(c) => c,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    let slot = match strided_entry_span(count, stride, index) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    proof {
        assert(slot.end as int <= field_len as int) by(nonlinear_arith)
            requires
                0 <= index < count,
                stride > 0,
                slot.start as int == 4 + index as int * stride as int,
                slot.end as int == slot.start as int + stride as int,
                count as int * stride as int + 4 == field_len as int;
    }
    T::decode_at(bytes, sp.start + slot.start)
}

/// Overwrites element `index` of a fixed-stride `List<T>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` and all bytes outside the target slot are untouched.
#[inline]
pub fn strided_list_set_in_struct<T: WireFixed>(
    bytes: &mut [u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    index: u32,
    val: T,
) -> (result: Result<()>)
    requires
        T::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        result.is_err() ==> final(bytes)@ == old(bytes)@,
        result.is_ok() ==> {
            let old_var = old(bytes)@.subrange(fixed_base as int, old(bytes)@.len() as int);
            let fspan = crate::struct_dir::spec_var_field_span(old_var, var_count, (used_len - fixed_base) as int, ord);
            let abs_off = fixed_base as int + fspan.start as int + 4 + (index as int) * (T::spec_size() as int);
            &&& fixed_base as int <= abs_off
            &&& abs_off + T::spec_size() as int <= used_len as int
            &&& final(bytes)@.subrange(abs_off, abs_off + T::spec_size() as int) == T::spec_encode(val)
            &&& forall|i: int| 0 <= i < old(bytes)@.len() && !(abs_off <= i < abs_off + T::spec_size() as int)
                ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
        },
        forall|i: int| 0 <= i < fixed_base as int && i < final(bytes)@.len()
            ==> #[trigger] final(bytes)@[i] == old(bytes)@[i],
{
    let stride = T::wire_size();
    if (stride as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let mut scratch = [0u8; MAX_VERUS_ENTRY_BYTES];
    match val.encode_at(&mut scratch, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let elem = subslice(&scratch, 0, stride as usize);
    strided_set_in_struct(bytes, used_len, fixed_base, var_count, ord, stride, index, elem)
}

/// Appends `val` to a fixed-stride `List<T>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_list_push_in_struct<T: WireFixed>(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    val: T,
) -> (result: Result<u32>)
    requires
        T::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok(next_used) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& next_used as int == *old(used_len) as int + T::spec_size() as int
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    let stride = T::wire_size();
    if (stride as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let mut scratch = [0u8; MAX_VERUS_ENTRY_BYTES];
    match val.encode_at(&mut scratch, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let elem = subslice(&scratch, 0, stride as usize);
    strided_push_in_struct(bytes, used_len, fixed_base, var_count, ord, stride, elem)
}

/// Looks up `key` in a fixed-stride `Map<K, V>` at variable field `ord`.
/// Assumes canonical wire-key order (`entries_sorted`) as maintained by `Account::verify` and `strided_map_upsert_in_struct`.
#[inline]
pub fn strided_map_get_in_struct<K: WireKey, V: WireFixed>(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
) -> (result: Result<Option<V>>)
    requires
        K::spec_size() <= MAX_VERUS_ENTRY_BYTES,
        K::spec_size() + V::spec_size() <= u32::MAX,
    ensures
        match result {
            Ok(_) => fixed_base <= used_len && (used_len as usize) <= bytes@.len(),
            Err(_) => true,
        },
{
    let kw = K::wire_size();
    if (kw as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let vw = V::wire_size();
    let stride = match kw.checked_add(vw) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field_len = (sp.end - sp.start) as usize;
    let field = subslice(bytes, sp.start as usize, field_len);
    let count = match strided_header_len(field, stride) {
        Ok(c) => c,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    let mut kbuf = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut kbuf, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let kslice = subslice(&kbuf, 0, kw as usize);
    let entries = subslice(bytes, (sp.start + 4) as usize, field_len - 4);
    let search = bsearch_strided(entries, count, kw, stride, kslice);
    if !search.found {
        return Ok(None);
    }
    let slot = match strided_entry_span(count, stride, search.index) {
        Ok(s) => s,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    proof {
        assert(slot.end as int <= field_len as int) by(nonlinear_arith)
            requires
                0 <= search.index < count,
                stride > 0,
                slot.start as int == 4 + search.index as int * stride as int,
                slot.end as int == slot.start as int + stride as int,
                count as int * stride as int + 4 == field_len as int;
    }
    match V::decode_at(bytes, sp.start + slot.start + kw) {
        Ok(v) => Ok(Some(v)),
        Err(e) => Err(e),
    }
}

/// Inserts or updates `(key, val)` in a fixed-stride `Map<K, V>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_map_upsert_in_struct<K: WireKey, V: WireFixed>(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
    val: V,
) -> (result: Result<(u32, bool)>)
    requires
        K::spec_size() + V::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, inserted)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!inserted ==> next_used == *old(used_len))
                &&& (inserted ==> next_used as int == *old(used_len) as int + (K::spec_size() + V::spec_size()) as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    let kw = K::wire_size();
    let vw = V::wire_size();
    let stride = match kw.checked_add(vw) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (stride as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let mut entry = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut entry, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match val.encode_at(&mut entry, kw) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let slice = subslice(&entry, 0, stride as usize);
    strided_upsert_in_struct(bytes, used_len, fixed_base, var_count, ord, kw, stride, slice)
}

/// Removes `key` from a fixed-stride `Map<K, V>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_map_remove_in_struct<K: WireKey, V: WireFixed>(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
) -> (result: Result<(u32, bool)>)
    requires
        K::spec_size() <= MAX_VERUS_ENTRY_BYTES,
        K::spec_size() + V::spec_size() <= u32::MAX,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, removed)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!removed ==> final(bytes)@ == old(bytes)@ && next_used == *old(used_len))
                &&& (removed ==> next_used as int == *old(used_len) as int - (K::spec_size() + V::spec_size()) as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    let kw = K::wire_size();
    if (kw as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let vw = V::wire_size();
    let stride = match kw.checked_add(vw) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let mut kbuf = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut kbuf, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let kslice = subslice(&kbuf, 0, kw as usize);
    strided_remove_in_struct(bytes, used_len, fixed_base, var_count, ord, kw, stride, kslice)
}

/// Checks membership of `key` in a fixed-stride `Set<K>` at variable field `ord`.
#[inline]
pub fn strided_set_contains_in_struct<K: WireKey>(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
) -> (result: Result<bool>)
    requires
        K::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        match result {
            Ok(_) => fixed_base <= used_len && (used_len as usize) <= bytes@.len(),
            Err(_) => true,
        },
{
    let kw = K::wire_size();
    if (kw as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field_len = (sp.end - sp.start) as usize;
    let field = subslice(bytes, sp.start as usize, field_len);
    let count = match strided_header_len(field, kw) {
        Ok(c) => c,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    let mut kbuf = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut kbuf, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let kslice = subslice(&kbuf, 0, kw as usize);
    let entries = subslice(bytes, (sp.start + 4) as usize, field_len - 4);
    Ok(bsearch_strided(entries, count, kw, kw, kslice).found)
}

/// Inserts `key` into a fixed-stride `Set<K>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_set_insert_in_struct<K: WireKey>(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
) -> (result: Result<(u32, bool)>)
    requires
        K::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, inserted)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!inserted ==> next_used == *old(used_len))
                &&& (inserted ==> next_used as int == *old(used_len) as int + K::spec_size() as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    let kw = K::wire_size();
    if (kw as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let mut kbuf = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut kbuf, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let kslice = subslice(&kbuf, 0, kw as usize);
    strided_upsert_in_struct(bytes, used_len, fixed_base, var_count, ord, kw, kw, kslice)
}

/// Removes `key` from a fixed-stride `Set<K>` at variable field `ord`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched.
#[inline]
pub fn strided_set_remove_in_struct<K: WireKey>(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    key: K,
) -> (result: Result<(u32, bool)>)
    requires
        K::spec_size() <= MAX_VERUS_ENTRY_BYTES,
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok((next_used, removed)) => {
                &&& *final(used_len) == next_used
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& (!removed ==> final(bytes)@ == old(bytes)@ && next_used == *old(used_len))
                &&& (removed ==> next_used as int == *old(used_len) as int - K::spec_size() as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    let kw = K::wire_size();
    if (kw as usize) > MAX_VERUS_ENTRY_BYTES {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let mut kbuf = [0u8; MAX_VERUS_ENTRY_BYTES];
    match key.encode_key_at(&mut kbuf, 0) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    let kslice = subslice(&kbuf, 0, kw as usize);
    strided_remove_in_struct(bytes, used_len, fixed_base, var_count, ord, kw, kw, kslice)
}

/// Returns the item count of a 1-level chunked variable collection (`List<Str>`, etc.) at `ord`.
#[inline]
pub fn chunked_list_len_in_struct(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
) -> (result: Result<u32>)
    ensures
        match result {
            Ok(_) => fixed_base <= used_len && (used_len as usize) <= bytes@.len(),
            Err(_) => true,
        },
    no_unwind
{
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field = subslice(bytes, sp.start as usize, (sp.end - sp.start) as usize);
    match read_outer_header(field) {
        Ok((count, _)) => Ok(count),
        Err(e) => Err(e.rebase(sp.start)),
    }
}

/// Resolves the account-relative byte span `[start, end)` of item `index` inside a 1-level
/// chunked variable collection at `ord`.
#[inline]
pub fn chunked_list_item_span_in_struct(
    bytes: &[u8],
    used_len: u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    index: u32,
) -> (result: Result<Span>)
    ensures
        match result {
            Ok(s) => fixed_base <= s.start && s.start <= s.end && s.end <= used_len && (used_len as usize) <= bytes@.len(),
            Err(_) => true,
        },
    no_unwind
{
    let sp = match var_field_span_in_struct(bytes, used_len, fixed_base, var_count, ord) {
        Ok(s) => s,
        Err(e) => return Err(e),
    };
    let field = subslice(bytes, sp.start as usize, (sp.end - sp.start) as usize);
    let loc = match lookup_item(field, index, DEFAULT_CHUNK_SIZE) {
        Ok(l) => l,
        Err(e) => return Err(e.rebase(sp.start)),
    };
    Ok(Span {
        start: sp.start + loc.item_span.start,
        end: sp.start + loc.item_span.end,
    })
}

/// Replaces a `Str` variable field at `ord` with UTF-8 validated bytes `new_utf8`.
/// Zero writes on error; fixed prefix `[0 .. fixed_base)` is 100% untouched, payload written verbatim,
/// and all trailing sibling fields are preserved at their shifted offset.
#[inline]
pub fn str_field_replace_in_struct(
    bytes: &mut [u8],
    used_len: &mut u32,
    fixed_base: u32,
    var_count: u16,
    ord: u16,
    new_utf8: &[u8],
) -> (result: Result<u32>)
    ensures
        final(bytes)@.len() == old(bytes)@.len(),
        match result {
            Err(_) => final(bytes)@ == old(bytes)@ && *final(used_len) == *old(used_len),
            Ok(next_used) => {
                let old_var = old(bytes)@.subrange(fixed_base as int, old(bytes)@.len() as int);
                let old_span = crate::struct_dir::spec_var_field_span(old_var, var_count, (*old(used_len) - fixed_base) as int, ord);
                let new_start = fixed_base as int + old_span.start as int;
                let new_end = new_start + new_utf8@.len() as int;
                &&& utf8_valid(new_utf8@, 0)
                &&& *final(used_len) == next_used
                &&& var_count >= 1 && ord < var_count
                &&& fixed_base <= *old(used_len)
                &&& fixed_base <= next_used
                &&& (next_used as usize) <= final(bytes)@.len()
                &&& next_used as int == *old(used_len) as int + new_utf8@.len() as int - (old_span.end as int - old_span.start as int)
                &&& new_end <= next_used as int
                &&& final(bytes)@.subrange(new_start, new_end) == new_utf8@
                &&& final(bytes)@.subrange(new_end, next_used as int)
                    == old(bytes)@.subrange(fixed_base as int + old_span.end as int, *old(used_len) as int)
                &&& forall|i: int| 0 <= i < fixed_base as int
                    ==> #[trigger] final(bytes)@[i] == old(bytes)@[i]
            },
        },
{
    match validate_utf8(new_utf8) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    replace_var_field(bytes, used_len, fixed_base, var_count, ord, new_utf8)
}

} // verus!
