//! Blubber paged B+tree map (`PagedMap<P=2048>`) primitives.
//!
//! Provides two wire layouts sharing a single entry-count and lookup interface:
//! - **Inline root (`height == 0`):** 4-byte header plus sorted
//!   6-byte slots and contiguous `key || val` payloads with zero page padding.
//! - **Paged B+tree (`1 <= height <= 4`):** 16-byte
//!   header followed by `page_count` fixed-size pages (`page_size`, default
//!   2,048 B) of internal pages (`kind = 1`) and backward-allocated
//!   leaf pages (`kind = 3`).
//!
//! All executable entry points verify under Verus `--no-cheating` with
//! `no_unwind`, zero heap allocations, small constant stack frames (`<= 3,840 B`
//! on SBF v0 and v3 via `[u16; 64]` multi-pass in-place compaction), and
//! validate-before-write error preservation (zero writes on `Err`).

use crate::encode::encode_bytes;
use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
use crate::search::{compare_lex_bytes, subslice};
#[cfg(verus_only)]
use crate::utf8::utf8_valid;
use crate::utf8::validate_utf8;
#[cfg(verus_only)]
use crate::words::{le_u16, le_word};
use crate::words::{read_contained_u16, read_contained_word, write_u16, write_u32, Span};
use core::cmp::Ordering;
use vstd::prelude::*;

/// Expands to a zero-initialized `u16` array literal so Verus preserves
/// `no_unwind` without calling `vstd::array::array_fill_for_copy_types`.
macro_rules! zero_u16_64 {
    () => {
        zero_u16_64!(@4 0u16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    };
    (@4 $($z:expr),*) => {
        [$($z,)* $($z,)* $($z,)* $($z),*]
    };
}

/// Early-return macro for `Result` that preserves `no_unwind` in Verus
/// (avoiding `core::ops::FromResidual::from_residual`).
macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return Err(e),
        }
    };
}

verus! {

// ============================================================================
// Blubber binary format Constants
// ============================================================================

/// Default `PagedMap` / `PagedSet` page size in bytes (`2,048 B`).
pub const DEFAULT_PAGE_SIZE: u16 = 2048;

/// Minimum supported `PagedMap` page size in bytes (`64 B`).
pub const MIN_PAGE_SIZE: u16 = 64;

/// Maximum supported `PagedMap` page size in bytes (`4,096 B`).
pub const MAX_PAGE_SIZE: u16 = 4096;

/// Maximum B+Tree height in paged B+tree mode (`1..=4`).
pub const MAX_TREE_HEIGHT: u8 = 4;

/// inline root header length in bytes (`[height, flags, count_lo, count_hi]`).
pub const INLINE_HEADER_LEN: u32 = 4;

/// paged B+tree header length in bytes.
pub const PAGED_HEADER_LEN: u32 = 16;

/// Slotted leaf page header length in bytes (`[kind, level, n_entries, free_lo, free_hi, next_leaf]`).
pub const LEAF_HEADER_LEN: u16 = 12;

/// Internal page header length in bytes (`[kind, level, n_keys, leftmost_child]`).
pub const INTERNAL_HEADER_LEN: u16 = 8;

/// Sentinel page ID indicating no next leaf.
pub const NO_PAGE: u32 = u32::MAX;

/// Page kind discriminant for internal B+Tree pages.
pub const PAGE_KIND_INTERNAL: u8 = 1;

/// Page kind discriminant for slotted leaf pages.
pub const PAGE_KIND_LEAF: u8 = 3;

/// Byte width of one inline or leaf slot directory entry `(off: u16, key_len: u16, val_len: u16)`.
pub const LEAF_SLOT_LEN: u16 = 6;

/// Byte width of one internal slot directory entry `(key_off: u16, key_len: u16, right_child: u32)`.
pub const INTERNAL_SLOT_LEN: u16 = 8;

/// Stack window size for multi-pass in-place compaction & non-overlap checks (`[u16; 64]` = 128 B).
const COMPACT_BATCH: usize = 64;

// ============================================================================
// Layer 1: Thin Verified Wrappers Over Shared `blubber-core` Primitives
// ============================================================================

/// Returns `true` iff `page_size` is within the supported `[MIN_PAGE_SIZE, MAX_PAGE_SIZE]` bounds.
#[allow(clippy::manual_range_contains)]
#[inline(always)]
fn is_valid_page_size(page_size: u16) -> (ok: bool)
    ensures ok <==> (MIN_PAGE_SIZE <= page_size && page_size <= MAX_PAGE_SIZE),
    no_unwind
{
    page_size >= MIN_PAGE_SIZE && page_size <= MAX_PAGE_SIZE
}

/// Range-indexed `no_unwind` subslice delegating to `crate::search::subslice`.
#[inline(always)]
fn slice_range(s: &[u8], start: usize, end: usize) -> (out: &[u8])
    requires start <= end <= s.len(),
    ensures out@ == s@.subrange(start as int, end as int),
    no_unwind
{
    subslice(s, start, end - start)
}

#[inline(always)]
fn write_u16_le(bytes: &mut [u8], at: usize, value: u16)
    requires at + 2 <= old(bytes).len() <= u32::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        le_u16(final(bytes)@, at as int) == value as int,
        forall|p: int| 0 <= p < old(bytes).len() && !(at <= p < at + 2)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let _res = write_u16(bytes, at as u32, value);
    proof { assert(_res.is_ok()); }
}

#[inline(always)]
fn write_u32_le(bytes: &mut [u8], at: usize, value: u32)
    requires at + 4 <= old(bytes).len() <= u32::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        le_word(final(bytes)@, at as int) == value as int,
        forall|p: int| 0 <= p < old(bytes).len() && !(at <= p < at + 4)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let _res = write_u32(bytes, at as u32, value);
    proof { assert(_res.is_ok()); }
}

#[inline(always)]
fn copy_into(dst: &mut [u8], dst_off: usize, src: &[u8])
    requires dst_off + src.len() <= old(dst).len(),
    ensures
        final(dst).len() == old(dst).len(),
        forall|p: int| 0 <= p < old(dst).len() ==> final(dst)@[p] ==
            if dst_off <= p < dst_off + src.len() { src@[p - dst_off] }
            else { old(dst)@[p] },
    no_unwind
{
    let (_, tail) = dst.split_at_mut(dst_off);
    let (chunk, _) = tail.split_at_mut(src.len());
    encode_bytes(src, chunk);
}

#[inline(always)]
fn zero_range(dst: &mut [u8], start: usize, len: usize)
    requires start + len <= old(dst).len(),
    ensures
        final(dst).len() == old(dst).len(),
        forall|p: int| 0 <= p < old(dst).len() ==> final(dst)@[p] ==
            if start <= p < start + len { 0u8 } else { old(dst)@[p] },
    no_unwind
{
    let mut i: usize = 0;
    while i < len
        invariant
            i <= len,
            start + len <= dst.len(),
            dst.len() == old(dst).len(),
            forall|p: int| 0 <= p < old(dst).len() ==> dst@[p] ==
                if start <= p < start + i { 0u8 } else { old(dst)@[p] },
        decreases len - i,
    {
        dst[start + i] = 0;
        i += 1;
    }
}

/// UTF-8 validator delegating to `crate::utf8::validate_utf8` with offset rebasing.
#[inline(always)]
fn check_utf8_slice(bytes: &[u8], base_offset: u32) -> (result: Result<()>)
    requires bytes.len() <= u32::MAX,
    ensures result.is_ok() == utf8_valid(bytes@, 0),
    no_unwind
{
    match validate_utf8(bytes) {
        Ok(()) => Ok(()),
        Err(e) => Err(e.rebase(base_offset)),
    }
}

/// Moves `[src_start..src_end)` to `dst` inside `buf` (`no_unwind`, infallible after preflight).
#[inline(always)]
fn move_within_checked(buf: &mut [u8], src_start: usize, src_end: usize, dst: usize)
    requires
        src_start <= src_end <= old(buf).len(),
        old(buf).len() <= u32::MAX,
        dst + (src_end - src_start) <= old(buf).len(),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len() ==> final(buf)@[p] ==
            if dst <= p < dst + (src_end - src_start) { old(buf)@[src_start + p - dst] }
            else { old(buf)@[p] },
    no_unwind
{
    let _res = move_bytes(
        buf,
        Span { start: src_start as u32, end: src_end as u32 },
        dst as u32,
    );
    proof { assert(_res.is_ok()); }
}

// ============================================================================
// Layer 2: Unified Slotted-Page Non-Overlap & Multi-Pass In-Place Compaction
// ============================================================================

/// Byte offset of slot `idx` in a leaf (`is_leaf = true`) or internal (`is_leaf = false`) page.
pub open spec fn page_slot_base(idx: int, is_leaf: bool) -> int {
    if is_leaf { LEAF_HEADER_LEN as int + idx * LEAF_SLOT_LEN as int }
    else { INTERNAL_HEADER_LEN as int + idx * INTERNAL_SLOT_LEN as int }
}

/// Byte length of the slot directory (header + `n` slots).
pub open spec fn page_dir_end(n: int, is_leaf: bool) -> int {
    page_slot_base(n, is_leaf)
}

/// Payload offset recorded in slot `idx`.
#[verifier::opaque]
pub open spec fn page_slot_off(page: Seq<u8>, idx: int, is_leaf: bool) -> int {
    le_u16(page, page_slot_base(idx, is_leaf))
}

/// Total payload bytes recorded in slot `idx` (`klen + vlen` for leaf, `klen` for internal).
#[verifier::opaque]
pub open spec fn page_slot_total(page: Seq<u8>, idx: int, is_leaf: bool) -> int {
    let b = page_slot_base(idx, is_leaf);
    if is_leaf { le_u16(page, b + 2) + le_u16(page, b + 4) }
    else { le_u16(page, b + 2) }
}

/// Sort key `((off as u32) << 16) | (idx as u32)` for deterministic descending scan.
#[verifier::opaque]
pub open spec fn slot_sort_key(off: int, idx: int) -> int {
    off * 65536 + idx
}

#[cfg(verus_only)]
proof fn lemma_slot_sort_key_order(o1: int, i1: int, o2: int, i2: int)
    requires
        0 <= i1 < 65536,
        0 <= i2 < 65536,
    ensures
        (o1 != o2 || i1 != i2) ==> slot_sort_key(o1, i1) != slot_sort_key(o2, i2),
        o1 < o2 ==> slot_sort_key(o1, i1) < slot_sort_key(o2, i2),
        slot_sort_key(o1, i1) > slot_sort_key(o2, i2) ==> o1 >= o2,
{
    reveal(slot_sort_key);
}

#[cfg(verus_only)]
proof fn lemma_slot_sort_key_ub(off: int, idx: int, ub: int)
    requires
        0 <= idx < 65536,
    ensures
        slot_sort_key(off, idx) < slot_sort_key(ub, 0) <==> off < ub,
{
    reveal(slot_sort_key);
}

#[cfg(verus_only)]
proof fn lemma_slot_sort_key_lt_max(off: int, idx: int)
    requires
        0 <= off <= u16::MAX as int,
        0 <= idx < 65535,
    ensures
        slot_sort_key(off, idx) < u32::MAX as int,
{
    reveal(slot_sort_key);
}

spec fn batch_contains(arr: [u16; COMPACT_BATCH], len: int, v: int) -> bool {
    exists|i: int| 0 <= i < len && (#[trigger] arr[i] as int) == v
}

#[cfg(verus_only)]
proof fn lemma_swap_preserves_batch_contains(
    orig: [u16; COMPACT_BATCH],
    pre: [u16; COMPACT_BATCH],
    post: [u16; COMPACT_BATCH],
    cnt: int,
    p: int,
    q: int,
)
    requires
        0 <= p < cnt <= COMPACT_BATCH,
        0 <= q < cnt <= COMPACT_BATCH,
        post[p] == pre[q],
        post[q] == pre[p],
        forall|k: int| 0 <= k < cnt && k != p && k != q ==> post[k] == pre[k],
        forall|j: int| 0 <= j < cnt ==> batch_contains(pre, cnt, #[trigger] orig[j] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(orig, cnt, #[trigger] pre[j] as int),
    ensures
        forall|j: int| 0 <= j < cnt ==> batch_contains(post, cnt, #[trigger] orig[j] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(orig, cnt, #[trigger] post[j] as int),
{
    assert forall|j: int| 0 <= j < cnt implies batch_contains(post, cnt, #[trigger] orig[j] as int) by {
        assert(batch_contains(pre, cnt, orig[j] as int));
        let i0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre[i] as int) == orig[j] as int;
        let i1: int = if i0 == p { q } else if i0 == q { p } else { i0 };
        assert(post[i1] as int == orig[j] as int);
    }
    assert forall|j: int| 0 <= j < cnt implies batch_contains(orig, cnt, #[trigger] post[j] as int) by {
        let j0: int = if j == p { q } else if j == q { p } else { j };
        assert(batch_contains(orig, cnt, pre[j0] as int));
    }
}

/// All `n` slots point to valid payload ranges inside `[free_hi, page_size]`.
pub open spec fn page_slots_in_bounds(page: Seq<u8>, n: int, free_hi: int, page_size: int, is_leaf: bool) -> bool {
    forall|i: int| 0 <= i < n ==> {
        let off = #[trigger] page_slot_off(page, i, is_leaf);
        let total = page_slot_total(page, i, is_leaf);
        if total > 0 { free_hi <= off && off + total <= page_size }
        else { off <= page_size }
    }
}

/// Every pair of non-empty payloads on the page is disjoint.
pub open spec fn page_slots_non_overlapping(page: Seq<u8>, n: int, is_leaf: bool) -> bool {
    forall|i: int, j: int|
        0 <= i < n && 0 <= j < n && i != j
        && page_slot_total(page, i, is_leaf) > 0 && page_slot_total(page, j, is_leaf) > 0
        ==> #[trigger] page_slot_off(page, i, is_leaf) + page_slot_total(page, i, is_leaf)
                <= #[trigger] page_slot_off(page, j, is_leaf)
            || page_slot_off(page, j, is_leaf) + page_slot_total(page, j, is_leaf)
                <= page_slot_off(page, i, is_leaf)
}

#[inline(always)]
fn read_slot_off_total(page: &[u8], idx: usize, is_leaf: bool) -> (res: (u16, usize))
    requires
        page_slot_base(idx as int + 1, is_leaf) <= page.len(),
    ensures
        res.0 as int == page_slot_off(page@, idx as int, is_leaf),
        res.1 as int == page_slot_total(page@, idx as int, is_leaf),
    no_unwind
{
    proof {
        reveal(page_slot_off);
        reveal(page_slot_total);
    }
    if is_leaf {
        proof {
            assert((LEAF_HEADER_LEN as int) + (idx as int) * (LEAF_SLOT_LEN as int) + (LEAF_SLOT_LEN as int) <= page.len())
                by(nonlinear_arith)
                requires LEAF_HEADER_LEN as int + (idx as int + 1) * LEAF_SLOT_LEN as int <= page.len(),
                    LEAF_HEADER_LEN == 12, LEAF_SLOT_LEN == 6;
        }
        let b = (LEAF_HEADER_LEN as usize) + idx * (LEAF_SLOT_LEN as usize);
        let off = read_contained_u16(page, b);
        let kl = read_contained_u16(page, b + 2) as usize;
        let vl = read_contained_u16(page, b + 4) as usize;
        (off, kl + vl)
    } else {
        proof {
            assert((INTERNAL_HEADER_LEN as int) + (idx as int) * (INTERNAL_SLOT_LEN as int) + (INTERNAL_SLOT_LEN as int) <= page.len())
                by(nonlinear_arith)
                requires INTERNAL_HEADER_LEN as int + (idx as int + 1) * INTERNAL_SLOT_LEN as int <= page.len(),
                    INTERNAL_HEADER_LEN == 8, INTERNAL_SLOT_LEN == 8;
        }
        let b = (INTERNAL_HEADER_LEN as usize) + idx * (INTERNAL_SLOT_LEN as usize);
        let off = read_contained_u16(page, b);
        let kl = read_contained_u16(page, b + 2) as usize;
        (off, kl)
    }
}

#[inline(always)]
fn make_sort_key(off: u16, idx: usize) -> (k: u32)
    requires idx < 65536,
    ensures k as int == slot_sort_key(off as int, idx as int),
    no_unwind
{
    let lo = idx as u32;
    let k = ((off as u32) << 16) | lo;
    proof {
        reveal(slot_sort_key);
        assert((((off as u32) << 16) | lo) as int == (off as int) * 65536 + (lo as int))
            by(bit_vector)
            requires lo < 65536;
    }
    k
}

/// Heap key shorthand: `slot_sort_key(page_slot_off(page, idx, is_leaf), idx)`.
spec fn heap_key(page: Seq<u8>, idx: u16, is_leaf: bool) -> int {
    slot_sort_key(page_slot_off(page, idx as int, is_leaf), idx as int)
}

/// Binary min-heap invariant over `batch[0..len]` ordered by `heap_key`.
#[verifier::opaque]
spec fn heap_prop(page: Seq<u8>, batch: [u16; COMPACT_BATCH], len: int, is_leaf: bool) -> bool {
    forall|c: int| 1 <= c < len ==>
        heap_key(page, batch[(c - 1) / 2], is_leaf) <= heap_key(page, #[trigger] batch[c], is_leaf)
}

#[verifier::opaque]
spec fn heap_sift_down_inv(page: Seq<u8>, batch: [u16; COMPACT_BATCH], cur: int, is_leaf: bool) -> bool {
    &&& forall|c: int| 1 <= c < COMPACT_BATCH && (c - 1) / 2 != cur ==>
            heap_key(page, batch[(c - 1) / 2], is_leaf)
                <= heap_key(page, #[trigger] batch[c], is_leaf)
    &&& (cur > 0 ==> forall|c: int| 1 <= c < COMPACT_BATCH && (c - 1) / 2 == cur ==>
            heap_key(page, batch[(cur - 1) / 2], is_leaf)
                <= heap_key(page, #[trigger] batch[c], is_leaf))
}

#[cfg(verus_only)]
proof fn lemma_heap_root_is_min(
    page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    len: int,
    q: int,
    is_leaf: bool,
)
    requires
        0 <= q < len <= COMPACT_BATCH,
        heap_prop(page, batch, len, is_leaf),
    ensures
        heap_key(page, batch[0], is_leaf) <= heap_key(page, batch[q], is_leaf),
    decreases q,
{
    reveal(heap_prop);
    if q > 0 {
        let p = (q - 1) / 2;
        lemma_heap_root_is_min(page, batch, len, p, is_leaf);
        assert(heap_key(page, batch[p], is_leaf) <= heap_key(page, batch[q], is_leaf));
    }
}

#[cfg(verus_only)]
proof fn lemma_heap_append_pre(
    page: Seq<u8>,
    old_batch: [u16; COMPACT_BATCH],
    new_batch: [u16; COMPACT_BATCH],
    old_cnt: int,
    is_leaf: bool,
)
    requires
        0 <= old_cnt < COMPACT_BATCH,
        heap_prop(page, old_batch, old_cnt, is_leaf),
        forall|i: int| 0 <= i < old_cnt ==> new_batch[i] == old_batch[i],
    ensures
        heap_prop(page, new_batch, old_cnt, is_leaf),
{
    reveal(heap_prop);
}

#[cfg(verus_only)]
proof fn lemma_heap_replace_root(
    page: Seq<u8>,
    old_batch: [u16; COMPACT_BATCH],
    new_batch: [u16; COMPACT_BATCH],
    is_leaf: bool,
)
    requires
        heap_prop(page, old_batch, COMPACT_BATCH as int, is_leaf),
        forall|i: int| 1 <= i < COMPACT_BATCH ==> new_batch[i] == old_batch[i],
    ensures
        heap_sift_down_inv(page, new_batch, 0, is_leaf),
{
    reveal(heap_prop);
    reveal(heap_sift_down_inv);
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_heap_sift_down_step(
    page: Seq<u8>,
    pre: [u16; COMPACT_BATCH],
    post: [u16; COMPACT_BATCH],
    cur: int,
    left: int,
    right: int,
    smallest: int,
    is_leaf: bool,
)
    requires
        0 <= cur < COMPACT_BATCH,
        left == 2 * cur + 1 < COMPACT_BATCH,
        right == left + 1,
        smallest == left || (right < COMPACT_BATCH && smallest == right),
        heap_sift_down_inv(page, pre, cur, is_leaf),
        heap_key(page, pre[smallest], is_leaf) < heap_key(page, pre[cur], is_leaf),
        heap_key(page, pre[smallest], is_leaf) <= heap_key(page, pre[left], is_leaf),
        right < COMPACT_BATCH ==> heap_key(page, pre[smallest], is_leaf) <= heap_key(page, pre[right], is_leaf),
        post[cur] == pre[smallest],
        post[smallest] == pre[cur],
        forall|k: int| 0 <= k < COMPACT_BATCH && k != cur && k != smallest ==> post[k] == pre[k],
    ensures
        heap_sift_down_inv(page, post, smallest, is_leaf),
{
    reveal(heap_sift_down_inv);
    assert forall|c: int| 1 <= c < COMPACT_BATCH && (c - 1) / 2 != smallest implies
        heap_key(page, post[(c - 1) / 2], is_leaf) <= heap_key(page, #[trigger] post[c], is_leaf)
    by {
        if c == cur {
            assert(cur > 0);
            assert(heap_key(page, pre[(cur - 1) / 2], is_leaf) <= heap_key(page, pre[smallest], is_leaf));
        } else if c == smallest {
            assert((c - 1) / 2 == cur);
        } else if (c - 1) / 2 == cur {
            assert(c == left || c == right);
        }
    }
    assert forall|c: int| 1 <= c < COMPACT_BATCH && (c - 1) / 2 == smallest implies
        heap_key(page, post[(smallest - 1) / 2], is_leaf) <= heap_key(page, #[trigger] post[c], is_leaf)
    by {
        assert((smallest - 1) / 2 == cur);
        assert(heap_key(page, pre[smallest], is_leaf) <= heap_key(page, pre[c], is_leaf));
    }
}

#[cfg(verus_only)]
proof fn lemma_heap_sift_down_finish(
    page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    cur: int,
    is_leaf: bool,
)
    requires
        0 <= cur < COMPACT_BATCH,
        heap_sift_down_inv(page, batch, cur, is_leaf),
        2 * cur + 1 >= COMPACT_BATCH || (
            heap_key(page, batch[cur], is_leaf) <= heap_key(page, batch[2 * cur + 1], is_leaf)
            && (2 * cur + 2 < COMPACT_BATCH ==> heap_key(page, batch[cur], is_leaf) <= heap_key(page, batch[2 * cur + 2], is_leaf))
        ),
    ensures
        heap_prop(page, batch, COMPACT_BATCH as int, is_leaf),
{
    reveal(heap_sift_down_inv);
    reveal(heap_prop);
    assert forall|c: int| 1 <= c < COMPACT_BATCH implies
        heap_key(page, batch[(c - 1) / 2], is_leaf) <= heap_key(page, #[trigger] batch[c], is_leaf)
    by {
        if (c - 1) / 2 == cur {
            assert(c == 2 * cur + 1 || c == 2 * cur + 2);
        }
    }
}

#[verifier::opaque]
spec fn heap_sift_up_inv(page: Seq<u8>, batch: [u16; COMPACT_BATCH], len: int, cur: int, is_leaf: bool) -> bool {
    &&& forall|c: int| 1 <= c < len && c != cur ==>
            heap_key(page, batch[(c - 1) / 2], is_leaf)
                <= heap_key(page, #[trigger] batch[c], is_leaf)
    &&& (cur > 0 ==> forall|c: int| 1 <= c < len && (c - 1) / 2 == cur ==>
            heap_key(page, batch[(cur - 1) / 2], is_leaf)
                <= heap_key(page, #[trigger] batch[c], is_leaf))
}

#[cfg(verus_only)]
proof fn lemma_heap_sift_up_init(
    page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    len: int,
    is_leaf: bool,
)
    requires
        1 <= len <= COMPACT_BATCH,
        heap_prop(page, batch, len - 1, is_leaf),
    ensures
        heap_sift_up_inv(page, batch, len, len - 1, is_leaf),
{
    reveal(heap_prop);
    reveal(heap_sift_up_inv);
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_heap_sift_up_step(
    page: Seq<u8>,
    pre: [u16; COMPACT_BATCH],
    post: [u16; COMPACT_BATCH],
    len: int,
    cur: int,
    parent: int,
    is_leaf: bool,
)
    requires
        1 <= cur < len <= COMPACT_BATCH,
        parent == (cur - 1) / 2,
        heap_sift_up_inv(page, pre, len, cur, is_leaf),
        heap_key(page, pre[cur], is_leaf) < heap_key(page, pre[parent], is_leaf),
        post[parent] == pre[cur],
        post[cur] == pre[parent],
        forall|k: int| 0 <= k < len && k != cur && k != parent ==> post[k] == pre[k],
    ensures
        heap_sift_up_inv(page, post, len, parent, is_leaf),
{
    reveal(heap_sift_up_inv);
    assert forall|c: int| 1 <= c < len && c != parent implies
        heap_key(page, post[(c - 1) / 2], is_leaf) <= heap_key(page, #[trigger] post[c], is_leaf)
    by {
        if c == cur {
            assert((c - 1) / 2 == parent);
        } else if (c - 1) / 2 == parent {
            assert(heap_key(page, pre[parent], is_leaf) <= heap_key(page, pre[c], is_leaf));
        } else if (c - 1) / 2 == cur {
            assert(heap_key(page, pre[parent], is_leaf) <= heap_key(page, pre[c], is_leaf));
        }
    }
    if parent > 0 {
        let gp = (parent - 1) / 2;
        assert forall|c: int| 1 <= c < len && (c - 1) / 2 == parent implies
            heap_key(page, post[gp], is_leaf) <= heap_key(page, #[trigger] post[c], is_leaf)
        by {
            assert(heap_key(page, pre[gp], is_leaf) <= heap_key(page, pre[parent], is_leaf));
            if c != cur {
                assert(heap_key(page, pre[parent], is_leaf) <= heap_key(page, pre[c], is_leaf));
            }
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_heap_sift_up_finish(
    page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    len: int,
    cur: int,
    is_leaf: bool,
)
    requires
        0 <= cur < len <= COMPACT_BATCH,
        heap_sift_up_inv(page, batch, len, cur, is_leaf),
        cur > 0 ==> heap_key(page, batch[(cur - 1) / 2], is_leaf) <= heap_key(page, batch[cur], is_leaf),
    ensures
        heap_prop(page, batch, len, is_leaf),
{
    reveal(heap_sift_up_inv);
    reveal(heap_prop);
}

/// Sifts newly appended `batch[len - 1]` up into a min-heap (`<= 6` steps).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn heap_sift_up(
    page: &[u8],
    batch: &mut [u16; COMPACT_BATCH],
    len: usize,
    is_leaf: bool,
    Ghost(n): Ghost<usize>,
)
    requires
        1 <= len <= COMPACT_BATCH,
        n <= 65535,
        page_dir_end(n as int, is_leaf) <= page.len(),
        forall|q: int| 0 <= q < len ==> 0 <= (#[trigger] old(batch)[q] as int) < n,
        forall|a: int, b: int| 0 <= a < len && 0 <= b < len && a != b
            ==> old(batch)[a] != old(batch)[b],
        heap_prop(page@, *old(batch), len as int - 1, is_leaf),
    ensures
        forall|q: int| 0 <= q < len ==> 0 <= (#[trigger] final(batch)[q] as int) < n,
        forall|a: int, b: int| 0 <= a < len && 0 <= b < len && a != b
            ==> final(batch)[a] != final(batch)[b],
        heap_prop(page@, *final(batch), len as int, is_leaf),
        forall|j: int| 0 <= j < len ==> batch_contains(*final(batch), len as int, #[trigger] old(batch)[j] as int),
        forall|j: int| 0 <= j < len ==> batch_contains(*old(batch), len as int, #[trigger] final(batch)[j] as int),
    no_unwind
{
    let ghost orig = *batch;
    proof {
        lemma_heap_sift_up_init(page@, *batch, len as int, is_leaf);
        assert forall|j: int| 0 <= j < len implies batch_contains(*batch, len as int, #[trigger] orig[j] as int) by {
            assert(batch[j] as int == orig[j] as int);
        }
        assert forall|j: int| 0 <= j < len implies batch_contains(orig, len as int, #[trigger] batch[j] as int) by {
            assert(orig[j] as int == batch[j] as int);
        }
    }
    let mut cur: usize = len - 1;
    while cur > 0
        invariant
            0 <= cur < len <= COMPACT_BATCH,
            n <= 65535,
            page_dir_end(n as int, is_leaf) <= page.len(),
            forall|q: int| 0 <= q < len ==> 0 <= (#[trigger] batch[q] as int) < n,
            forall|a: int, b: int| 0 <= a < len && 0 <= b < len && a != b
                ==> batch[a] != batch[b],
            forall|j: int| 0 <= j < len ==> batch_contains(*batch, len as int, #[trigger] orig[j] as int),
            forall|j: int| 0 <= j < len ==> batch_contains(orig, len as int, #[trigger] batch[j] as int),
            heap_sift_up_inv(page@, *batch, len as int, cur as int, is_leaf),
        ensures
            cur > 0 ==> heap_key(page@, batch[(cur as int - 1) / 2], is_leaf) <= heap_key(page@, batch[cur as int], is_leaf),
        decreases cur,
    {
        let parent = (cur - 1) / 2;
        let c_idx = batch[cur];
        let p_idx = batch[parent];
        let (c_off, _) = read_slot_off_total(page, c_idx as usize, is_leaf);
        let (p_off, _) = read_slot_off_total(page, p_idx as usize, is_leaf);
        let c_key = make_sort_key(c_off, c_idx as usize);
        let p_key = make_sort_key(p_off, p_idx as usize);
        if p_key <= c_key {
            break;
        }
        let ghost pre = *batch;
        batch[parent] = c_idx;
        batch[cur] = p_idx;
        proof {
            lemma_swap_preserves_batch_contains(orig, pre, *batch, len as int, parent as int, cur as int);
            lemma_heap_sift_up_step(page@, pre, *batch, len as int, cur as int, parent as int, is_leaf);
        }
        cur = parent;
    }
    proof {
        lemma_heap_sift_up_finish(page@, *batch, len as int, cur as int, is_leaf);
    }
}

/// Restores the 64-element binary min-heap after replacing `batch[0]` (`<= 6` steps).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn heap_sift_down(
    page: &[u8],
    batch: &mut [u16; COMPACT_BATCH],
    is_leaf: bool,
    Ghost(n): Ghost<usize>,
) -> (new_min: u32)
    requires
        n <= 65535,
        page_dir_end(n as int, is_leaf) <= page.len(),
        forall|q: int| 0 <= q < COMPACT_BATCH ==> 0 <= (#[trigger] old(batch)[q] as int) < n,
        forall|a: int, b: int| 0 <= a < COMPACT_BATCH && 0 <= b < COMPACT_BATCH && a != b
            ==> old(batch)[a] != old(batch)[b],
        heap_sift_down_inv(page@, *old(batch), 0, is_leaf),
    ensures
        forall|q: int| 0 <= q < COMPACT_BATCH ==> 0 <= (#[trigger] final(batch)[q] as int) < n,
        forall|a: int, b: int| 0 <= a < COMPACT_BATCH && 0 <= b < COMPACT_BATCH && a != b
            ==> final(batch)[a] != final(batch)[b],
        heap_prop(page@, *final(batch), COMPACT_BATCH as int, is_leaf),
        new_min as int == heap_key(page@, final(batch)[0], is_leaf),
        forall|q: int| 0 <= q < COMPACT_BATCH ==>
            heap_key(page@, #[trigger] final(batch)[q], is_leaf) >= new_min as int,
        forall|j: int| 0 <= j < COMPACT_BATCH ==> batch_contains(*final(batch), COMPACT_BATCH as int, #[trigger] old(batch)[j] as int),
        forall|j: int| 0 <= j < COMPACT_BATCH ==> batch_contains(*old(batch), COMPACT_BATCH as int, #[trigger] final(batch)[j] as int),
    no_unwind
{
    let ghost orig = *batch;
    proof {
        assert forall|j: int| 0 <= j < COMPACT_BATCH implies batch_contains(*batch, COMPACT_BATCH as int, #[trigger] orig[j] as int) by {
            assert(batch[j] as int == orig[j] as int);
        }
        assert forall|j: int| 0 <= j < COMPACT_BATCH implies batch_contains(orig, COMPACT_BATCH as int, #[trigger] batch[j] as int) by {
            assert(orig[j] as int == batch[j] as int);
        }
    }
    let mut cur: usize = 0;
    while 2 * cur + 1 < COMPACT_BATCH
        invariant
            cur < COMPACT_BATCH,
            n <= 65535,
            page_dir_end(n as int, is_leaf) <= page.len(),
            forall|q: int| 0 <= q < COMPACT_BATCH ==> 0 <= (#[trigger] batch[q] as int) < n,
            forall|a: int, b: int| 0 <= a < COMPACT_BATCH && 0 <= b < COMPACT_BATCH && a != b
                ==> batch[a] != batch[b],
            forall|j: int| 0 <= j < COMPACT_BATCH ==> batch_contains(*batch, COMPACT_BATCH as int, #[trigger] orig[j] as int),
            forall|j: int| 0 <= j < COMPACT_BATCH ==> batch_contains(orig, COMPACT_BATCH as int, #[trigger] batch[j] as int),
            heap_sift_down_inv(page@, *batch, cur as int, is_leaf),
        ensures
            2 * cur + 1 >= COMPACT_BATCH || (
                heap_key(page@, batch[cur as int], is_leaf) <= heap_key(page@, batch[2 * cur as int + 1], is_leaf)
                && (2 * cur + 2 < COMPACT_BATCH ==> heap_key(page@, batch[cur as int], is_leaf) <= heap_key(page@, batch[2 * cur as int + 2], is_leaf))
            ),
        decreases COMPACT_BATCH - cur,
    {
        let left = 2 * cur + 1;
        let right = left + 1;
        let cur_idx = batch[cur];
        let (cur_off, _) = read_slot_off_total(page, cur_idx as usize, is_leaf);
        let cur_key = make_sort_key(cur_off, cur_idx as usize);

        let l_idx = batch[left];
        let (l_off, _) = read_slot_off_total(page, l_idx as usize, is_leaf);
        let l_key = make_sort_key(l_off, l_idx as usize);

        let mut smallest = left;
        let mut s_idx = l_idx;
        let mut s_key = l_key;
        if right < COMPACT_BATCH {
            let r_idx = batch[right];
            let (r_off, _) = read_slot_off_total(page, r_idx as usize, is_leaf);
            let r_key = make_sort_key(r_off, r_idx as usize);
            if r_key < l_key {
                smallest = right;
                s_idx = r_idx;
                s_key = r_key;
            }
        }
        if cur_key <= s_key {
            break;
        }
        let ghost pre = *batch;
        batch[cur] = s_idx;
        batch[smallest] = cur_idx;
        proof {
            lemma_swap_preserves_batch_contains(orig, pre, *batch, COMPACT_BATCH as int, cur as int, smallest as int);
            lemma_heap_sift_down_step(page@, pre, *batch, cur as int, left as int, right as int, smallest as int, is_leaf);
        }
        cur = smallest;
    }
    proof {
        lemma_heap_sift_down_finish(page@, *batch, cur as int, is_leaf);
    }
    let root_idx = batch[0] as usize;
    let (root_off, _) = read_slot_off_total(page, root_idx, is_leaf);
    let new_min = make_sort_key(root_off, root_idx);
    proof {
        assert forall|q: int| 0 <= q < COMPACT_BATCH implies
            heap_key(page@, #[trigger] batch[q], is_leaf) >= new_min as int
        by {
            lemma_heap_root_is_min(page@, *batch, COMPACT_BATCH as int, q, is_leaf);
        }
    }
    new_min
}

/// Selects up to `COMPACT_BATCH` (64) non-empty slots with the largest
/// `slot_sort_key(off, idx) < upper_bound` into `batch[0..cnt]`, maintaining a
/// 64-element binary min-heap (`<= 6` sift steps per candidate, 128 B stack).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn select_top_k_key(
    page: &[u8],
    n_entries: u16,
    upper_bound: u32,
    is_leaf: bool,
    batch: &mut [u16; COMPACT_BATCH],
) -> (res: (usize, u32))
    requires
        page_dir_end(n_entries as int, is_leaf) <= page.len(),
    ensures
        res.0 <= COMPACT_BATCH,
        res.0 > 0 ==> exists|j: int| 0 <= j < res.0
            && slot_sort_key(page_slot_off(page@, #[trigger] final(batch)[j] as int, is_leaf), final(batch)[j] as int)
                == res.1 as int,
        forall|j: int| 0 <= j < res.0 ==> {
            let idx = #[trigger] final(batch)[j] as int;
            &&& 0 <= idx < n_entries as int
            &&& page_slot_total(page@, idx, is_leaf) > 0
            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) < upper_bound as int
            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) >= res.1 as int
        },
        forall|a: int, b: int| 0 <= a < res.0 && 0 <= b < res.0 && a != b
            ==> final(batch)[a] != final(batch)[b],
        forall|k: int| 0 <= k < n_entries as int && page_slot_total(page@, k, is_leaf) > 0
            && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < upper_bound as int
            ==> (exists|j: int| 0 <= j < res.0 && #[trigger] final(batch)[j] as int == k)
                || (res.0 == COMPACT_BATCH
                    && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < res.1 as int),
    no_unwind
{
    let n = n_entries as usize;
    let mut cnt: usize = 0;
    let mut min_key: u32 = u32::MAX;
    let mut s: usize = 0;
    proof { reveal(heap_prop); }
    while s < n
        invariant
            s <= n,
            n == n_entries as usize,
            page_dir_end(n as int, is_leaf) <= page.len(),
            cnt <= COMPACT_BATCH,
            heap_prop(page@, *batch, cnt as int, is_leaf),
            cnt > 0 ==> min_key as int == heap_key(page@, batch[0], is_leaf),
            forall|j: int| 0 <= j < cnt ==> {
                let idx = #[trigger] batch[j] as int;
                &&& 0 <= idx < s
                &&& page_slot_total(page@, idx, is_leaf) > 0
                &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) < upper_bound as int
                &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) >= min_key as int
            },
            forall|a: int, b: int| 0 <= a < cnt && 0 <= b < cnt && a != b ==> batch[a] != batch[b],
            forall|k: int| 0 <= k < s && page_slot_total(page@, k, is_leaf) > 0
                && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < upper_bound as int
                ==> (exists|j: int| 0 <= j < cnt && #[trigger] batch[j] as int == k)
                    || (cnt == COMPACT_BATCH
                        && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < min_key as int),
        decreases n - s,
    {
        let (off, total) = read_slot_off_total(page, s, is_leaf);
        if total > 0 {
            let key = make_sort_key(off, s);
            if key < upper_bound {
                if cnt < COMPACT_BATCH {
                    let ghost old_batch = *batch;
                    let ghost old_cnt = cnt;
                    batch[cnt] = s as u16;
                    cnt += 1;
                    let ghost pre_sift = *batch;
                    proof {
                        lemma_heap_append_pre(page@, old_batch, pre_sift, old_cnt as int, is_leaf);
                    }
                    heap_sift_up(page, batch, cnt, is_leaf, Ghost(n));
                    let root_idx = batch[0] as usize;
                    let (root_off, _) = read_slot_off_total(page, root_idx, is_leaf);
                    min_key = make_sort_key(root_off, root_idx);
                    proof {
                        assert forall|j: int| 0 <= j < cnt implies {
                            let idx = #[trigger] batch[j] as int;
                            &&& 0 <= idx < s + 1
                            &&& page_slot_total(page@, idx, is_leaf) > 0
                            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) < upper_bound as int
                            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) >= min_key as int
                        } by {
                            assert(batch_contains(pre_sift, cnt as int, batch[j] as int));
                            let j0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre_sift[i] as int) == batch[j] as int;
                            if j0 < old_cnt as int {
                                assert(pre_sift[j0] == old_batch[j0]);
                            }
                            lemma_heap_root_is_min(page@, *batch, cnt as int, j, is_leaf);
                        }
                        assert forall|k: int| 0 <= k < s + 1 && page_slot_total(page@, k, is_leaf) > 0
                            && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < upper_bound as int
                            implies (exists|j: int| 0 <= j < cnt && #[trigger] batch[j] as int == k)
                        by {
                            if k == s as int {
                                assert(batch_contains(*batch, cnt as int, pre_sift[old_cnt as int] as int));
                            } else {
                                let j0 = choose|j: int| 0 <= j < old_cnt && #[trigger] old_batch[j] as int == k;
                                assert(pre_sift[j0] as int == k);
                                assert(batch_contains(*batch, cnt as int, pre_sift[j0] as int));
                            }
                        }
                    }
                } else if key > min_key {
                    let ghost old_min_key = min_key;
                    let ghost old_batch = *batch;
                    batch[0] = s as u16;
                    let ghost pre_sift = *batch;
                    proof {
                        lemma_heap_replace_root(page@, old_batch, pre_sift, is_leaf);
                    }
                    let new_min = heap_sift_down(page, batch, is_leaf, Ghost(n));
                    proof {
                        assert forall|j: int| 0 <= j < COMPACT_BATCH implies {
                            let idx = #[trigger] batch[j] as int;
                            &&& 0 <= idx < s + 1
                            &&& page_slot_total(page@, idx, is_leaf) > 0
                            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) < upper_bound as int
                            &&& slot_sort_key(page_slot_off(page@, idx, is_leaf), idx) >= new_min as int
                        } by {
                            assert(batch_contains(pre_sift, COMPACT_BATCH as int, batch[j] as int));
                            let j0 = choose|i: int| 0 <= i < COMPACT_BATCH && (#[trigger] pre_sift[i] as int) == batch[j] as int;
                            if j0 > 0 {
                                assert(pre_sift[j0] == old_batch[j0]);
                            }
                        }
                        let root_j0 = choose|i: int| 0 <= i < COMPACT_BATCH && (#[trigger] pre_sift[i] as int) == batch[0] as int;
                        let r_idx = batch[0] as int;
                        let old_root = old_batch[0] as int;
                        assert(r_idx != old_root) by {
                            if root_j0 == 0 {
                                assert(r_idx == s as int);
                            } else {
                                assert(old_batch[root_j0] != old_batch[0]);
                            }
                        }
                        assert(new_min >= old_min_key) by {
                            if root_j0 == 0 {
                                assert(new_min == key);
                            } else {
                                assert(pre_sift[root_j0] == old_batch[root_j0]);
                            }
                        }
                        lemma_slot_sort_key_order(
                            page_slot_off(page@, r_idx, is_leaf), r_idx,
                            page_slot_off(page@, old_root, is_leaf), old_root,
                        );
                        assert(new_min > old_min_key);
                        assert forall|k: int| 0 <= k < s + 1 && page_slot_total(page@, k, is_leaf) > 0
                            && slot_sort_key(page_slot_off(page@, k, is_leaf), k) < upper_bound as int
                            implies (exists|j: int| 0 <= j < COMPACT_BATCH && #[trigger] batch[j] as int == k)
                                || slot_sort_key(page_slot_off(page@, k, is_leaf), k) < new_min as int
                        by {
                            if k == s as int {
                                assert(batch_contains(*batch, COMPACT_BATCH as int, pre_sift[0] as int));
                            } else if exists|j: int| 0 <= j < COMPACT_BATCH && #[trigger] old_batch[j] as int == k {
                                let j0 = choose|j: int| 0 <= j < COMPACT_BATCH && old_batch[j] as int == k;
                                if j0 != 0 {
                                    assert(pre_sift[j0] as int == k);
                                    assert(batch_contains(*batch, COMPACT_BATCH as int, pre_sift[j0] as int));
                                } else {
                                    assert(k == old_root);
                                    assert(slot_sort_key(page_slot_off(page@, k, is_leaf), k) == old_min_key as int);
                                }
                            }
                        }
                    }
                    min_key = new_min;
                } else {
                    proof {
                        let mp_idx = batch[0] as int;
                        lemma_slot_sort_key_order(off as int, s as int, page_slot_off(page@, mp_idx, is_leaf), mp_idx);
                    }
                }
            }
        }
        s += 1;
    }
    proof {
        if cnt > 0 {
            assert(slot_sort_key(page_slot_off(page@, batch[0] as int, is_leaf), batch[0] as int) == min_key as int);
        }
    }
    (cnt, min_key)
}

/// Insertion-sorts `batch[0..cnt]` strictly descending by `slot_sort_key`,
/// preserving the exact multiset of slot indices in `batch[0..cnt]`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn sort_batch_desc_key(
    page: &[u8],
    cnt: usize,
    is_leaf: bool,
    batch: &mut [u16; COMPACT_BATCH],
    Ghost(n): Ghost<usize>,
)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        n <= 65535,
        page_dir_end(n as int, is_leaf) <= page.len(),
        forall|j: int| 0 <= j < cnt ==> 0 <= (#[trigger] old(batch)[j] as int) < n,
        forall|a: int, b: int| 0 <= a < cnt && 0 <= b < cnt && a != b
            ==> old(batch)[a] != old(batch)[b],
    ensures
        forall|j: int| 0 <= j < cnt ==> 0 <= (#[trigger] final(batch)[j] as int) < n,
        forall|a: int, b: int| 0 <= a < cnt && 0 <= b < cnt && a != b
            ==> final(batch)[a] != final(batch)[b],
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            slot_sort_key(page_slot_off(page@, #[trigger] final(batch)[x] as int, is_leaf), final(batch)[x] as int)
                > slot_sort_key(page_slot_off(page@, #[trigger] final(batch)[y] as int, is_leaf), final(batch)[y] as int),
        // Exact permutation of `old(batch)[0..cnt]`.
        forall|j: int| 0 <= j < cnt ==> batch_contains(*final(batch), cnt as int, #[trigger] old(batch)[j] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(*old(batch), cnt as int, #[trigger] final(batch)[j] as int),
    no_unwind
{
    let ghost orig = *batch;
    proof {
        assert forall|j: int| 0 <= j < cnt implies batch_contains(*batch, cnt as int, #[trigger] orig[j] as int) by {
            assert(batch[j] as int == orig[j] as int);
        }
        assert forall|j: int| 0 <= j < cnt implies batch_contains(orig, cnt as int, #[trigger] batch[j] as int) by {
            assert(orig[j] as int == batch[j] as int);
        }
    }
    let mut a: usize = 1;
    while a < cnt
        invariant
            1 <= a <= cnt <= COMPACT_BATCH,
            n <= 65535,
            page_dir_end(n as int, is_leaf) <= page.len(),
            forall|j: int| 0 <= j < cnt ==> 0 <= (#[trigger] batch[j] as int) < n,
            forall|x: int, y: int| 0 <= x < cnt && 0 <= y < cnt && x != y ==> batch[x] != batch[y],
            forall|x: int, y: int| 0 <= x < y < a ==>
                slot_sort_key(page_slot_off(page@, #[trigger] batch[x] as int, is_leaf), batch[x] as int)
                    > slot_sort_key(page_slot_off(page@, #[trigger] batch[y] as int, is_leaf), batch[y] as int),
            forall|j: int| 0 <= j < cnt ==> batch_contains(*batch, cnt as int, #[trigger] orig[j] as int),
            forall|j: int| 0 <= j < cnt ==> batch_contains(orig, cnt as int, #[trigger] batch[j] as int),
        decreases cnt - a,
    {
        let cur_idx = batch[a];
        let (cur_off, _) = read_slot_off_total(page, cur_idx as usize, is_leaf);
        let cur_key = make_sort_key(cur_off, cur_idx as usize);
        let mut b: usize = a;
        while b > 0
            invariant
                0 <= b <= a < cnt <= COMPACT_BATCH,
                n <= 65535,
                page_dir_end(n as int, is_leaf) <= page.len(),
                0 <= cur_idx < n,
                cur_off as int == page_slot_off(page@, cur_idx as int, is_leaf),
                cur_key as int == slot_sort_key(cur_off as int, cur_idx as int),
                batch[b as int] == cur_idx,
                forall|j: int| 0 <= j < cnt ==> 0 <= (#[trigger] batch[j] as int) < n,
                forall|x: int, y: int| 0 <= x < cnt && 0 <= y < cnt && x != y ==> batch[x] != batch[y],
                forall|x: int, y: int| 0 <= x < y <= a && x != b && y != b ==>
                    slot_sort_key(page_slot_off(page@, #[trigger] batch[x] as int, is_leaf), batch[x] as int)
                        > slot_sort_key(page_slot_off(page@, #[trigger] batch[y] as int, is_leaf), batch[y] as int),
                forall|y: int| b < y <= a ==>
                    cur_key as int > slot_sort_key(page_slot_off(page@, #[trigger] batch[y] as int, is_leaf), batch[y] as int),
                forall|j: int| 0 <= j < cnt ==> batch_contains(*batch, cnt as int, #[trigger] orig[j] as int),
                forall|j: int| 0 <= j < cnt ==> batch_contains(orig, cnt as int, #[trigger] batch[j] as int),
            ensures
                b > 0 ==> slot_sort_key(page_slot_off(page@, batch[b as int - 1] as int, is_leaf), batch[b as int - 1] as int)
                    > cur_key as int,
            decreases b,
        {
            let prev_idx = batch[b - 1];
            let (prev_off, _) = read_slot_off_total(page, prev_idx as usize, is_leaf);
            let prev_key = make_sort_key(prev_off, prev_idx as usize);
            proof {
                assert(prev_idx != cur_idx);
                lemma_slot_sort_key_order(prev_off as int, prev_idx as int, cur_off as int, cur_idx as int);
            }
            if prev_key > cur_key {
                break;
            }
            let ghost pre = *batch;
            batch[b] = prev_idx;
            batch[b - 1] = cur_idx;
            proof {
                lemma_swap_preserves_batch_contains(orig, pre, *batch, cnt as int, b as int - 1, b as int);
            }
            b -= 1;
        }
        proof {
            assert forall|x: int, y: int| 0 <= x < y < a + 1 implies
                slot_sort_key(page_slot_off(page@, #[trigger] batch[x] as int, is_leaf), batch[x] as int)
                    > slot_sort_key(page_slot_off(page@, #[trigger] batch[y] as int, is_leaf), batch[y] as int)
            by {
                if x != b as int && y != b as int {
                    // Already ordered by inner invariant.
                } else if x == b as int {
                    // `cur_key > batch[y]` by inner invariant.
                } else {
                    // `y == b`, so `b > 0`, and loop broke with `key(batch[b - 1]) > cur_key`.
                    if x < b as int - 1 {
                        assert(slot_sort_key(page_slot_off(page@, batch[x] as int, is_leaf), batch[x] as int)
                            > slot_sort_key(page_slot_off(page@, batch[b as int - 1] as int, is_leaf), batch[b as int - 1] as int));
                    }
                }
            }
        }
        a += 1;
    }
}

#[verifier::opaque]
spec fn slots_start_above(page: Seq<u8>, n: int, ub: int, prev_start: int, is_leaf: bool) -> bool {
    forall|s: int| 0 <= s < n && page_slot_total(page, s, is_leaf) > 0
        && slot_sort_key(page_slot_off(page, s, is_leaf), s) >= ub
        ==> prev_start <= page_slot_off(page, s, is_leaf)
}

#[verifier::opaque]
spec fn slots_disjoint_above(page: Seq<u8>, n: int, ub: int, is_leaf: bool) -> bool {
    forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
        && page_slot_total(page, a, is_leaf) > 0 && page_slot_total(page, b, is_leaf) > 0
        && slot_sort_key(page_slot_off(page, a, is_leaf), a) >= ub
        && slot_sort_key(page_slot_off(page, b, is_leaf), b) >= ub
        ==> #[trigger] page_slot_off(page, a, is_leaf) + page_slot_total(page, a, is_leaf)
                <= #[trigger] page_slot_off(page, b, is_leaf)
            || page_slot_off(page, b, is_leaf) + page_slot_total(page, b, is_leaf)
                <= page_slot_off(page, a, is_leaf)
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_verify_batch_step(
    page: Seq<u8>,
    pre_sort: [u16; COMPACT_BATCH],
    batch: [u16; COMPACT_BATCH],
    cnt: int,
    n: int,
    prev_upper: u32,
    min_key: u32,
    new_upper: u32,
    prev_start_before: int,
    prev_start: int,
    is_leaf: bool,
)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        slots_start_above(page, n, prev_upper as int, prev_start_before, is_leaf),
        slots_disjoint_above(page, n, prev_upper as int, is_leaf),
        new_upper as int == slot_sort_key(page_slot_off(page, batch[cnt - 1] as int, is_leaf), batch[cnt - 1] as int),
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] pre_sort[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(page, idx, is_leaf) > 0
            &&& slot_sort_key(page_slot_off(page, idx, is_leaf), idx) < prev_upper as int
            &&& slot_sort_key(page_slot_off(page, idx, is_leaf), idx) >= min_key as int
        },
        exists|q: int| 0 <= q < cnt
            && slot_sort_key(page_slot_off(page, #[trigger] pre_sort[q] as int, is_leaf), pre_sort[q] as int) == min_key as int,
        forall|s: int| 0 <= s < n && page_slot_total(page, s, is_leaf) > 0
            && slot_sort_key(page_slot_off(page, s, is_leaf), s) < prev_upper as int
            && (cnt < COMPACT_BATCH || slot_sort_key(page_slot_off(page, s, is_leaf), s) >= min_key as int)
            ==> exists|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == s,
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            slot_sort_key(page_slot_off(page, #[trigger] batch[x] as int, is_leaf), batch[x] as int)
                > slot_sort_key(page_slot_off(page, #[trigger] batch[y] as int, is_leaf), batch[y] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(batch, cnt, #[trigger] pre_sort[j] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(pre_sort, cnt, #[trigger] batch[j] as int),
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            prev_start <= page_slot_off(page, idx, is_leaf)
                && page_slot_off(page, idx, is_leaf) + page_slot_total(page, idx, is_leaf) <= prev_start_before
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(page, #[trigger] batch[y] as int, is_leaf)
                + page_slot_total(page, batch[y] as int, is_leaf)
            <= page_slot_off(page, #[trigger] batch[x] as int, is_leaf),
    ensures
        new_upper == min_key,
        new_upper < prev_upper,
        slots_start_above(page, n, new_upper as int, prev_start, is_leaf),
        slots_disjoint_above(page, n, new_upper as int, is_leaf),
        cnt < COMPACT_BATCH ==> page_slots_non_overlapping(page, n, is_leaf),
{
    reveal(slots_start_above);
    reveal(slots_disjoint_above);
    let mj0 = choose|q: int| 0 <= q < cnt
        && slot_sort_key(page_slot_off(page, #[trigger] pre_sort[q] as int, is_leaf), pre_sort[q] as int) == min_key as int;
    assert(batch_contains(batch, cnt, pre_sort[mj0] as int));
    let mj = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[mj0] as int;
    if mj < cnt - 1 {
        assert(slot_sort_key(page_slot_off(page, batch[mj] as int, is_leaf), batch[mj] as int)
            > slot_sort_key(page_slot_off(page, batch[cnt - 1] as int, is_leaf), batch[cnt - 1] as int));
        assert(batch_contains(pre_sort, cnt, batch[cnt - 1] as int));
        let l0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre_sort[i] as int) == batch[cnt - 1] as int;
        assert(slot_sort_key(page_slot_off(page, pre_sort[l0] as int, is_leaf), pre_sort[l0] as int) >= min_key as int);
        assert(false);
    }
    assert(new_upper == min_key);
    assert(batch_contains(pre_sort, cnt, batch[cnt - 1] as int));
    let l0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre_sort[i] as int) == batch[cnt - 1] as int;
    assert(slot_sort_key(page_slot_off(page, pre_sort[l0] as int, is_leaf), pre_sort[l0] as int) < prev_upper as int);
    assert(new_upper < prev_upper);

    assert forall|s: int| 0 <= s < n && page_slot_total(page, s, is_leaf) > 0
        && slot_sort_key(page_slot_off(page, s, is_leaf), s) >= new_upper as int
        implies prev_start <= page_slot_off(page, s, is_leaf)
    by {
        if slot_sort_key(page_slot_off(page, s, is_leaf), s) < prev_upper as int {
            let q0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == s;
            assert(batch_contains(batch, cnt, pre_sort[q0] as int));
            let q = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[q0] as int;
            assert(prev_start <= page_slot_off(page, batch[q] as int, is_leaf));
        }
    }
    assert forall|x: int, y: int| 0 <= x < n && 0 <= y < n && x != y
        && page_slot_total(page, x, is_leaf) > 0 && page_slot_total(page, y, is_leaf) > 0
        && slot_sort_key(page_slot_off(page, x, is_leaf), x) >= new_upper as int
        && slot_sort_key(page_slot_off(page, y, is_leaf), y) >= new_upper as int
        implies page_slot_off(page, x, is_leaf) + page_slot_total(page, x, is_leaf)
                <= page_slot_off(page, y, is_leaf)
            || page_slot_off(page, y, is_leaf) + page_slot_total(page, y, is_leaf)
                <= page_slot_off(page, x, is_leaf)
    by {
        let kx = slot_sort_key(page_slot_off(page, x, is_leaf), x);
        let ky = slot_sort_key(page_slot_off(page, y, is_leaf), y);
        if kx >= prev_upper as int && ky >= prev_upper as int {
        } else if kx < prev_upper as int && ky < prev_upper as int {
            let qx0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == x;
            assert(batch_contains(batch, cnt, pre_sort[qx0] as int));
            let qx = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[qx0] as int;
            let qy0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == y;
            assert(batch_contains(batch, cnt, pre_sort[qy0] as int));
            let qy = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[qy0] as int;
            assert(qx != qy);
        } else if kx < prev_upper as int {
            let qx0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == x;
            assert(batch_contains(batch, cnt, pre_sort[qx0] as int));
            let qx = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[qx0] as int;
            assert(page_slot_off(page, batch[qx] as int, is_leaf) + page_slot_total(page, batch[qx] as int, is_leaf) <= prev_start_before);
            assert(prev_start_before <= page_slot_off(page, y, is_leaf));
        } else {
            let qy0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == y;
            assert(batch_contains(batch, cnt, pre_sort[qy0] as int));
            let qy = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[qy0] as int;
            assert(page_slot_off(page, batch[qy] as int, is_leaf) + page_slot_total(page, batch[qy] as int, is_leaf) <= prev_start_before);
            assert(prev_start_before <= page_slot_off(page, x, is_leaf));
        }
    }
    if cnt < COMPACT_BATCH {
        assert forall|x: int, y: int| 0 <= x < n && 0 <= y < n && x != y
            && page_slot_total(page, x, is_leaf) > 0 && page_slot_total(page, y, is_leaf) > 0
            implies page_slot_off(page, x, is_leaf) + page_slot_total(page, x, is_leaf)
                    <= page_slot_off(page, y, is_leaf)
                || page_slot_off(page, y, is_leaf) + page_slot_total(page, y, is_leaf)
                    <= page_slot_off(page, x, is_leaf)
        by {
            if slot_sort_key(page_slot_off(page, x, is_leaf), x) < prev_upper as int {
                let qx0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == x;
                assert(slot_sort_key(page_slot_off(page, x, is_leaf), x) >= new_upper as int);
            }
            if slot_sort_key(page_slot_off(page, y, is_leaf), y) < prev_upper as int {
                let qy0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == y;
                assert(slot_sort_key(page_slot_off(page, y, is_leaf), y) >= new_upper as int);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn check_batch_non_overlap(
    page: &[u8],
    batch: &[u16; COMPACT_BATCH],
    cnt: usize,
    prev_start_in: usize,
    is_leaf: bool,
    Ghost(n): Ghost<usize>,
    Ghost(free_hi): Ghost<u16>,
    Ghost(page_size): Ghost<u16>,
) -> (result: Result<usize>)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        page_size >= MIN_PAGE_SIZE,
        page.len() == page_size as usize,
        page_dir_end(n as int, is_leaf) <= free_hi as int <= page_size as int,
        page_slots_in_bounds(page@, n as int, free_hi as int, page_size as int, is_leaf),
        prev_start_in <= page_size as usize,
        forall|q: int| 0 <= q < cnt ==> 0 <= (#[trigger] batch[q] as int) < n,
    ensures
        match result {
            Ok(prev_start) => {
                &&& prev_start <= prev_start_in <= page_size as usize
                &&& forall|q: int| 0 <= q < cnt ==> {
                    let idx = #[trigger] batch[q] as int;
                    prev_start <= page_slot_off(page@, idx, is_leaf)
                        && page_slot_off(page@, idx, is_leaf) + page_slot_total(page@, idx, is_leaf) <= prev_start_in
                }
                &&& forall|x: int, y: int| 0 <= x < y < cnt ==>
                    page_slot_off(page@, #[trigger] batch[y] as int, is_leaf)
                        + page_slot_total(page@, batch[y] as int, is_leaf)
                    <= page_slot_off(page@, #[trigger] batch[x] as int, is_leaf)
            }
            Err(_) => true,
        },
    no_unwind
{
    let mut prev_start = prev_start_in;
    let mut j: usize = 0;
    while j < cnt
        invariant
            j <= cnt <= COMPACT_BATCH,
            page_size >= MIN_PAGE_SIZE,
            page.len() == page_size as usize,
            page_dir_end(n as int, is_leaf) <= free_hi as int <= page_size as int,
            page_slots_in_bounds(page@, n as int, free_hi as int, page_size as int, is_leaf),
            prev_start <= prev_start_in <= page_size as usize,
            forall|q: int| 0 <= q < cnt ==> 0 <= (#[trigger] batch[q] as int) < n,
            forall|q: int| 0 <= q < j ==> {
                let idx = #[trigger] batch[q] as int;
                prev_start <= page_slot_off(page@, idx, is_leaf)
                    && page_slot_off(page@, idx, is_leaf) + page_slot_total(page@, idx, is_leaf) <= prev_start_in
            },
            forall|x: int, y: int| 0 <= x < y < j ==>
                page_slot_off(page@, #[trigger] batch[y] as int, is_leaf)
                    + page_slot_total(page@, batch[y] as int, is_leaf)
                <= page_slot_off(page@, #[trigger] batch[x] as int, is_leaf),
        decreases cnt - j,
    {
        let sidx = batch[j] as usize;
        let (off, total) = read_slot_off_total(page, sidx, is_leaf);
        let off_u = off as usize;
        if off_u + total > prev_start {
            proof {
                if is_leaf {
                    assert((LEAF_HEADER_LEN as int) + (sidx as int) * (LEAF_SLOT_LEN as int) + (LEAF_SLOT_LEN as int) <= page_size as int)
                        by(nonlinear_arith)
                        requires sidx < n, LEAF_HEADER_LEN as int + n * LEAF_SLOT_LEN as int <= page_size as int,
                            LEAF_HEADER_LEN == 12, LEAF_SLOT_LEN == 6;
                } else {
                    assert((INTERNAL_HEADER_LEN as int) + (sidx as int) * (INTERNAL_SLOT_LEN as int) + (INTERNAL_SLOT_LEN as int) <= page_size as int)
                        by(nonlinear_arith)
                        requires sidx < n, INTERNAL_HEADER_LEN as int + n * INTERNAL_SLOT_LEN as int <= page_size as int,
                            INTERNAL_HEADER_LEN == 8, INTERNAL_SLOT_LEN == 8;
                }
            }
            let err_at = if is_leaf {
                (LEAF_HEADER_LEN as usize + sidx * LEAF_SLOT_LEN as usize) as u32
            } else {
                (INTERNAL_HEADER_LEN as usize + sidx * INTERNAL_SLOT_LEN as usize) as u32
            };
            return Err(Error::new(ErrorKind::InvalidBoundary, err_at));
        }
        prev_start = off_u;
        j += 1;
    }
    Ok(prev_start)
}

/// `O(n)` fast-path non-overlap check for monotonically descending or
/// monotonically ascending slot offsets (covers 100% of sequential and
/// reverse-sequential inserts in a single linear pass).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn try_verify_slots_monotonic(
    page: &[u8],
    n_entries: u16,
    Ghost(free_hi): Ghost<u16>,
    page_size: u16,
    is_leaf: bool,
) -> (ok: bool)
    requires
        page_size >= MIN_PAGE_SIZE,
        page.len() == page_size as usize,
        page_dir_end(n_entries as int, is_leaf) <= free_hi as int <= page_size as int,
        page_slots_in_bounds(page@, n_entries as int, free_hi as int, page_size as int, is_leaf),
    ensures
        ok ==> page_slots_non_overlapping(page@, n_entries as int, is_leaf),
    no_unwind
{
    let n = n_entries as usize;
    let psize = page_size as usize;

    // Pass 1: strictly descending non-overlapping offsets (backward-allocated common case).
    let mut prev_start: usize = psize;
    let mut desc_ok: bool = true;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_entries as usize,
            psize == page_size as usize,
            page.len() == psize,
            page_dir_end(n as int, is_leaf) <= free_hi as int <= psize,
            page_slots_in_bounds(page@, n as int, free_hi as int, psize as int, is_leaf),
            prev_start <= psize,
            desc_ok ==> forall|a: int| 0 <= a < i && page_slot_total(page@, a, is_leaf) > 0
                ==> prev_start <= #[trigger] page_slot_off(page@, a, is_leaf),
            desc_ok ==> forall|a: int, b: int| 0 <= a < b < i
                && page_slot_total(page@, a, is_leaf) > 0 && page_slot_total(page@, b, is_leaf) > 0
                ==> #[trigger] page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                    <= #[trigger] page_slot_off(page@, a, is_leaf),
        ensures
            desc_ok ==> i == n,
        decreases n - i,
    {
        let (off, total) = read_slot_off_total(page, i, is_leaf);
        if total > 0 {
            let off_u = off as usize;
            if off_u + total > prev_start {
                desc_ok = false;
                break;
            }
            prev_start = off_u;
        }
        i += 1;
    }
    if desc_ok {
        proof {
            assert forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
                && page_slot_total(page@, a, is_leaf) > 0 && page_slot_total(page@, b, is_leaf) > 0
                implies page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                        <= page_slot_off(page@, b, is_leaf)
                    || page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                        <= page_slot_off(page@, a, is_leaf)
            by {
                if a < b {
                    assert(page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                        <= page_slot_off(page@, a, is_leaf));
                } else {
                    assert(page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                        <= page_slot_off(page@, b, is_leaf));
                }
            }
        }
        return true;
    }

    // Pass 2: strictly ascending non-overlapping offsets (reverse-sequential inserts).
    let mut prev_end: usize = 0;
    let mut asc_ok: bool = true;
    let mut j: usize = 0;
    while j < n
        invariant
            j <= n,
            n == n_entries as usize,
            psize == page_size as usize,
            page.len() == psize,
            page_dir_end(n as int, is_leaf) <= free_hi as int <= psize,
            page_slots_in_bounds(page@, n as int, free_hi as int, psize as int, is_leaf),
            prev_end <= psize,
            asc_ok ==> forall|a: int| 0 <= a < j && page_slot_total(page@, a, is_leaf) > 0
                ==> #[trigger] page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                    <= prev_end,
            asc_ok ==> forall|a: int, b: int| 0 <= a < b < j
                && page_slot_total(page@, a, is_leaf) > 0 && page_slot_total(page@, b, is_leaf) > 0
                ==> #[trigger] page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                    <= #[trigger] page_slot_off(page@, b, is_leaf),
        ensures
            asc_ok ==> j == n,
        decreases n - j,
    {
        let (off, total) = read_slot_off_total(page, j, is_leaf);
        if total > 0 {
            let off_u = off as usize;
            if off_u < prev_end {
                asc_ok = false;
                break;
            }
            prev_end = off_u + total;
        }
        j += 1;
    }
    if asc_ok {
        proof {
            assert forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
                && page_slot_total(page@, a, is_leaf) > 0 && page_slot_total(page@, b, is_leaf) > 0
                implies page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                        <= page_slot_off(page@, b, is_leaf)
                    || page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                        <= page_slot_off(page@, a, is_leaf)
            by {
                if a < b {
                    assert(page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                        <= page_slot_off(page@, b, is_leaf));
                } else {
                    assert(page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                        <= page_slot_off(page@, a, is_leaf));
                }
            }
        }
        return true;
    }

    false
}

/// Shared multi-pass `[u16; 64]` (128 B stack) pairwise non-overlap verifier
/// for both slotted leaf pages (`is_leaf = true`) and internal pages (`is_leaf = false`).
/// Uses an `O(n)` monotonic fast-path before falling back to the min-heap multi-pass scan.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_slots_non_overlap(
    page: &[u8],
    n_entries: u16,
    Ghost(free_hi): Ghost<u16>,
    page_size: u16,
    is_leaf: bool,
) -> (result: Result<()>)
    requires
        page_size >= MIN_PAGE_SIZE,
        page.len() == page_size as usize,
        page_dir_end(n_entries as int, is_leaf) <= free_hi as int <= page_size as int,
        page_slots_in_bounds(page@, n_entries as int, free_hi as int, page_size as int, is_leaf),
    ensures
        result.is_ok() ==> page_slots_non_overlapping(page@, n_entries as int, is_leaf),
    no_unwind
{
    if try_verify_slots_monotonic(page, n_entries, Ghost(free_hi), page_size, is_leaf) {
        return Ok(());
    }
    let ghost n = n_entries as usize;
    let psize = page_size as usize;
    let mut upper_bound: u32 = u32::MAX;
    let mut prev_start: usize = psize;
    let mut batch: [u16; COMPACT_BATCH] = zero_u16_64!();

    proof {
        reveal(slots_start_above);
        reveal(slots_disjoint_above);
        assert forall|s: int| 0 <= s < n && page_slot_total(page@, s, is_leaf) > 0 implies
            slot_sort_key(page_slot_off(page@, s, is_leaf), s) < u32::MAX as int
        by {
            assert(page_slot_off(page@, s, is_leaf) >= 0);
            lemma_slot_sort_key_lt_max(page_slot_off(page@, s, is_leaf), s);
        }
        assert(slots_start_above(page@, n as int, u32::MAX as int, psize as int, is_leaf));
        assert(slots_disjoint_above(page@, n as int, u32::MAX as int, is_leaf));
    }

    loop
        invariant
            n == n_entries as usize,
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            page.len() == psize,
            page_dir_end(n as int, is_leaf) <= free_hi as int <= psize,
            page_slots_in_bounds(page@, n as int, free_hi as int, psize as int, is_leaf),
            prev_start <= psize,
            slots_start_above(page@, n as int, upper_bound as int, prev_start as int, is_leaf),
            slots_disjoint_above(page@, n as int, upper_bound as int, is_leaf),
        decreases upper_bound,
    {
        let (cnt, _min_key) = select_top_k_key(page, n_entries, upper_bound, is_leaf, &mut batch);
        let ghost min_key = _min_key;
        if cnt == 0 {
            proof {
                reveal(slots_disjoint_above);
                assert forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
                    && page_slot_total(page@, a, is_leaf) > 0 && page_slot_total(page@, b, is_leaf) > 0
                    implies page_slot_off(page@, a, is_leaf) + page_slot_total(page@, a, is_leaf)
                            <= page_slot_off(page@, b, is_leaf)
                        || page_slot_off(page@, b, is_leaf) + page_slot_total(page@, b, is_leaf)
                            <= page_slot_off(page@, a, is_leaf)
                by {
                    assert(slot_sort_key(page_slot_off(page@, a, is_leaf), a) >= upper_bound as int);
                    assert(slot_sort_key(page_slot_off(page@, b, is_leaf), b) >= upper_bound as int);
                }
            }
            return Ok(());
        }

        let ghost pre_sort = batch;
        sort_batch_desc_key(page, cnt, is_leaf, &mut batch, Ghost(n));

        let ghost prev_upper = upper_bound;
        let ghost prev_start_before = prev_start;
        let chk_res = check_batch_non_overlap(
            page, &batch, cnt, prev_start, is_leaf,
            Ghost(n), Ghost(free_hi), Ghost(page_size),
        );
        prev_start = tri!(chk_res);

        let last_idx = batch[cnt - 1] as usize;
        let (last_off, _) = read_slot_off_total(page, last_idx, is_leaf);
        let new_upper = make_sort_key(last_off, last_idx);
        proof {
            lemma_verify_batch_step(
                page@, pre_sort, batch, cnt as int, n as int,
                prev_upper, min_key, new_upper, prev_start_before as int, prev_start as int, is_leaf,
            );
        }
        upper_bound = new_upper;
        if cnt < COMPACT_BATCH {
            return Ok(());
        }
    }
}

/// Moves one slot's payload from `off_u` upward to `new_off` and updates its slot offset,
/// preserving header bytes and all other slots' `(off, total)`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn slide_one_slot(
    page: &mut [u8],
    sidx: usize,
    off_u: usize,
    total: usize,
    new_off: usize,
    is_leaf: bool,
    Ghost(n): Ghost<usize>,
)
    requires
        sidx < n,
        page_dir_end(n as int, is_leaf) <= off_u <= new_off,
        new_off + total <= old(page).len() <= u16::MAX,
        off_u + total <= old(page).len(),
        page_slot_off(old(page)@, sidx as int, is_leaf) == off_u as int,
        page_slot_total(old(page)@, sidx as int, is_leaf) == total as int,
    ensures
        final(page).len() == old(page).len(),
        forall|p: int| 0 <= p < (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int })
            ==> #[trigger] final(page)@[p] == old(page)@[p],
        page_slot_off(final(page)@, sidx as int, is_leaf) == new_off as int,
        page_slot_total(final(page)@, sidx as int, is_leaf) == total as int,
        forall|s: int| 0 <= s < n && s != sidx as int ==>
            #[trigger] page_slot_off(final(page)@, s, is_leaf) == page_slot_off(old(page)@, s, is_leaf),
        forall|s: int| 0 <= s < n && s != sidx as int ==>
            #[trigger] page_slot_total(final(page)@, s, is_leaf) == page_slot_total(old(page)@, s, is_leaf),
    no_unwind
{
    if new_off != off_u {
        let ghost pre = page@;
        let ghost dir_end = page_dir_end(n as int, is_leaf);
        move_within_checked(page, off_u, off_u + total, new_off);
        proof {
            if is_leaf {
                assert((LEAF_HEADER_LEN as int) + (sidx as int) * (LEAF_SLOT_LEN as int) + (LEAF_SLOT_LEN as int) <= dir_end)
                    by(nonlinear_arith)
                    requires sidx < n, dir_end == LEAF_HEADER_LEN as int + n * LEAF_SLOT_LEN as int,
                        LEAF_HEADER_LEN == 12, LEAF_SLOT_LEN == 6;
            } else {
                assert((INTERNAL_HEADER_LEN as int) + (sidx as int) * (INTERNAL_SLOT_LEN as int) + (INTERNAL_SLOT_LEN as int) <= dir_end)
                    by(nonlinear_arith)
                    requires sidx < n, dir_end == INTERNAL_HEADER_LEN as int + n * INTERNAL_SLOT_LEN as int,
                        INTERNAL_HEADER_LEN == 8, INTERNAL_SLOT_LEN == 8;
            }
        }
        let sbase = if is_leaf {
            (LEAF_HEADER_LEN as usize) + sidx * (LEAF_SLOT_LEN as usize)
        } else {
            (INTERNAL_HEADER_LEN as usize) + sidx * (INTERNAL_SLOT_LEN as usize)
        };
        write_u16_le(page, sbase, new_off as u16);
        proof {
            reveal(page_slot_off);
            reveal(page_slot_total);
            assert forall|s: int| 0 <= s < n && s != sidx as int implies
                #[trigger] page_slot_off(page@, s, is_leaf) == page_slot_off(pre, s, is_leaf)
                && page_slot_total(page@, s, is_leaf) == page_slot_total(pre, s, is_leaf)
            by {
                let sb = page_slot_base(s, is_leaf);
                let sl = if is_leaf { LEAF_SLOT_LEN as int } else { INTERNAL_SLOT_LEN as int };
                assert(sb + sl <= dir_end <= new_off);
                assert(sb + sl <= sbase || sbase + 2 <= sb);
            }
            assert(page_slot_total(page@, sidx as int, is_leaf) == page_slot_total(pre, sidx as int, is_leaf)) by {
                let sb = page_slot_base(sidx as int, is_leaf);
                let sl = if is_leaf { LEAF_SLOT_LEN as int } else { INTERNAL_SLOT_LEN as int };
                assert(sb + sl <= dir_end <= new_off);
            }
        }
    }
}

#[verifier::opaque]
spec fn compact_partition_inv(
    page: Seq<u8>,
    orig_page: Seq<u8>,
    n: int,
    upper_bound: int,
    dest_end: int,
    psize: int,
    is_leaf: bool,
) -> bool {
    forall|s: int| 0 <= s < n ==> {
        &&& page_slot_total(page, s, is_leaf) == page_slot_total(orig_page, s, is_leaf)
        &&& if page_slot_total(orig_page, s, is_leaf) > 0 && page_slot_off(orig_page, s, is_leaf) < upper_bound {
            page_slot_off(page, s, is_leaf) == page_slot_off(orig_page, s, is_leaf)
                && page_slot_off(orig_page, s, is_leaf) + page_slot_total(orig_page, s, is_leaf) <= upper_bound
        } else if page_slot_total(orig_page, s, is_leaf) > 0 {
            dest_end <= page_slot_off(page, s, is_leaf)
                && page_slot_off(page, s, is_leaf) + page_slot_total(page, s, is_leaf) <= psize
        } else {
            page_slot_off(page, s, is_leaf) <= psize
        }
    }
}

#[verifier::opaque]
spec fn compact_disjoint_inv(
    page: Seq<u8>,
    orig_page: Seq<u8>,
    n: int,
    upper_bound: int,
    is_leaf: bool,
) -> bool {
    forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
        && page_slot_total(orig_page, a, is_leaf) > 0 && page_slot_total(orig_page, b, is_leaf) > 0
        && page_slot_off(orig_page, a, is_leaf) >= upper_bound
        && page_slot_off(orig_page, b, is_leaf) >= upper_bound
        ==> #[trigger] page_slot_off(page, a, is_leaf) + page_slot_total(page, a, is_leaf)
                <= #[trigger] page_slot_off(page, b, is_leaf)
            || page_slot_off(page, b, is_leaf) + page_slot_total(page, b, is_leaf)
                <= page_slot_off(page, a, is_leaf)
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_slide_batch_post(
    pre_page: Seq<u8>,
    post_page: Seq<u8>,
    orig_page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    cnt: int,
    n: int,
    old_upper: int,
    next_upper: int,
    dest_end_in: int,
    dest_end: int,
    psize: int,
    is_leaf: bool,
)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        next_upper < old_upper <= psize,
        dest_end <= dest_end_in <= psize,
        page_slots_non_overlapping(orig_page, n, is_leaf),
        compact_partition_inv(pre_page, orig_page, n, old_upper, dest_end_in, psize, is_leaf),
        compact_disjoint_inv(pre_page, orig_page, n, old_upper, is_leaf),
        page_slot_off(orig_page, batch[cnt - 1] as int, is_leaf) == next_upper,
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(orig_page, idx, is_leaf) > 0
            &&& page_slot_off(orig_page, idx, is_leaf) < old_upper
            &&& page_slot_off(orig_page, idx, is_leaf) >= next_upper
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
                > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf),
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            && next_upper <= page_slot_off(orig_page, s, is_leaf) < old_upper
            ==> exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s,
        forall|s: int| 0 <= s < n ==>
            page_slot_total(post_page, s, is_leaf) == page_slot_total(pre_page, s, is_leaf),
        forall|s: int| 0 <= s < n && !batch_contains(batch, cnt, s)
            ==> #[trigger] page_slot_off(post_page, s, is_leaf) == page_slot_off(pre_page, s, is_leaf),
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            dest_end <= page_slot_off(post_page, idx, is_leaf)
                && page_slot_off(post_page, idx, is_leaf) + page_slot_total(post_page, idx, is_leaf) <= dest_end_in
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(post_page, #[trigger] batch[y] as int, is_leaf)
                + page_slot_total(post_page, batch[y] as int, is_leaf)
            <= page_slot_off(post_page, #[trigger] batch[x] as int, is_leaf),
    ensures
        compact_partition_inv(post_page, orig_page, n, next_upper, dest_end, psize, is_leaf),
        compact_disjoint_inv(post_page, orig_page, n, next_upper, is_leaf),
{
    reveal(compact_partition_inv);
    reveal(compact_disjoint_inv);
    let last = batch[cnt - 1] as int;
    assert forall|s: int| 0 <= s < n implies {
        &&& page_slot_total(post_page, s, is_leaf) == page_slot_total(orig_page, s, is_leaf)
        &&& if page_slot_total(orig_page, s, is_leaf) > 0 && page_slot_off(orig_page, s, is_leaf) < next_upper {
            page_slot_off(post_page, s, is_leaf) == page_slot_off(orig_page, s, is_leaf)
                && page_slot_off(orig_page, s, is_leaf) + page_slot_total(orig_page, s, is_leaf) <= next_upper
        } else if page_slot_total(orig_page, s, is_leaf) > 0 {
            dest_end <= page_slot_off(post_page, s, is_leaf)
                && page_slot_off(post_page, s, is_leaf) + page_slot_total(post_page, s, is_leaf) <= psize
        } else {
            page_slot_off(post_page, s, is_leaf) <= psize
        }
    } by {
        if page_slot_total(orig_page, s, is_leaf) > 0 && page_slot_off(orig_page, s, is_leaf) < next_upper {
            assert(!batch_contains(batch, cnt, s));
            assert(page_slot_off(post_page, s, is_leaf) == page_slot_off(pre_page, s, is_leaf));
            assert(s != last);
            assert(page_slot_off(orig_page, s, is_leaf) + page_slot_total(orig_page, s, is_leaf) <= next_upper);
        } else if page_slot_total(orig_page, s, is_leaf) > 0 && page_slot_off(orig_page, s, is_leaf) < old_upper {
            let q = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s;
            assert(dest_end <= page_slot_off(post_page, batch[q] as int, is_leaf));
        } else {
            assert(!batch_contains(batch, cnt, s));
            assert(page_slot_off(post_page, s, is_leaf) == page_slot_off(pre_page, s, is_leaf));
        }
    }
    assert forall|a: int, b: int| 0 <= a < n && 0 <= b < n && a != b
        && page_slot_total(orig_page, a, is_leaf) > 0 && page_slot_total(orig_page, b, is_leaf) > 0
        && page_slot_off(orig_page, a, is_leaf) >= next_upper
        && page_slot_off(orig_page, b, is_leaf) >= next_upper
        implies page_slot_off(post_page, a, is_leaf) + page_slot_total(post_page, a, is_leaf)
                <= page_slot_off(post_page, b, is_leaf)
            || page_slot_off(post_page, b, is_leaf) + page_slot_total(post_page, b, is_leaf)
                <= page_slot_off(post_page, a, is_leaf)
    by {
        let oa = page_slot_off(orig_page, a, is_leaf);
        let ob = page_slot_off(orig_page, b, is_leaf);
        if oa >= old_upper && ob >= old_upper {
            assert(!batch_contains(batch, cnt, a));
            assert(!batch_contains(batch, cnt, b));
            assert(page_slot_off(post_page, a, is_leaf) == page_slot_off(pre_page, a, is_leaf));
            assert(page_slot_off(post_page, b, is_leaf) == page_slot_off(pre_page, b, is_leaf));
        } else if oa < old_upper && ob < old_upper {
            let qa = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == a;
            let qb = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == b;
            assert(qa != qb);
        } else if oa < old_upper {
            let qa = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == a;
            assert(!batch_contains(batch, cnt, b));
            assert(page_slot_off(post_page, batch[qa] as int, is_leaf) + page_slot_total(post_page, batch[qa] as int, is_leaf) <= dest_end_in);
            assert(dest_end_in <= page_slot_off(post_page, b, is_leaf));
        } else {
            let qb = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == b;
            assert(!batch_contains(batch, cnt, a));
            assert(page_slot_off(post_page, batch[qb] as int, is_leaf) + page_slot_total(post_page, batch[qb] as int, is_leaf) <= dest_end_in);
            assert(dest_end_in <= page_slot_off(post_page, a, is_leaf));
        }
    }
}

/// Sum of `page_slot_total(page, s, is_leaf)` for `0 <= s < n`.
pub open spec fn spec_sum_slot_totals(page: Seq<u8>, n: int, is_leaf: bool) -> int
    decreases n,
{
    if n <= 0 { 0 }
    else { spec_sum_slot_totals(page, n - 1, is_leaf) + page_slot_total(page, n - 1, is_leaf) }
}

/// Sum of `page_slot_total(orig_page, s, is_leaf)` for `0 <= s < k`
/// whose original offset is `>= upper_bound`.
#[verifier::opaque]
spec fn spec_sum_above(orig_page: Seq<u8>, k: int, upper_bound: int, is_leaf: bool) -> int
    decreases k,
{
    if k <= 0 { 0 }
    else {
        spec_sum_above(orig_page, k - 1, upper_bound, is_leaf)
            + if page_slot_total(orig_page, k - 1, is_leaf) > 0
                  && page_slot_off(orig_page, k - 1, is_leaf) >= upper_bound
              { page_slot_total(orig_page, k - 1, is_leaf) }
              else { 0 }
    }
}

/// Sum of `page_slot_total(orig_page, batch[q], is_leaf)` for `0 <= q < j`.
spec fn spec_sum_batch(orig_page: Seq<u8>, batch: [u16; COMPACT_BATCH], j: int, is_leaf: bool) -> int
    decreases j,
{
    if j <= 0 { 0 }
    else { spec_sum_batch(orig_page, batch, j - 1, is_leaf) + page_slot_total(orig_page, batch[j - 1] as int, is_leaf) }
}

/// Helper: sum of `page_slot_total(orig_page, batch[q], is_leaf)` for `0 <= q < j` with `batch[q] < k`.
spec fn spec_sum_batch_below(orig_page: Seq<u8>, batch: [u16; COMPACT_BATCH], j: int, k: int, is_leaf: bool) -> int
    decreases j,
{
    if j <= 0 { 0 }
    else {
        spec_sum_batch_below(orig_page, batch, j - 1, k, is_leaf)
            + if (batch[j - 1] as int) < k { page_slot_total(orig_page, batch[j - 1] as int, is_leaf) }
              else { 0 }
    }
}

#[cfg(verus_only)]
proof fn lemma_page_slot_total_nonneg(page: Seq<u8>, s: int, is_leaf: bool)
    requires
        0 <= s,
        page_slot_base(s + 1, is_leaf) <= page.len(),
    ensures
        page_slot_total(page, s, is_leaf) >= 0,
{
    reveal(page_slot_total);
}

#[cfg(verus_only)]
proof fn lemma_sum_slot_totals_eq(a: Seq<u8>, b: Seq<u8>, n: int, is_leaf: bool)
    requires
        0 <= n,
        forall|s: int| 0 <= s < n ==> page_slot_total(a, s, is_leaf) == page_slot_total(b, s, is_leaf),
    ensures
        spec_sum_slot_totals(a, n, is_leaf) == spec_sum_slot_totals(b, n, is_leaf),
    decreases n,
{
    if n > 0 {
        lemma_sum_slot_totals_eq(a, b, n - 1, is_leaf);
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_slot_totals_update(before: Seq<u8>, after: Seq<u8>, n: int, idx: int, is_leaf: bool)
    requires
        0 <= idx < n,
        forall|s: int| 0 <= s < n && s != idx ==> page_slot_total(after, s, is_leaf) == page_slot_total(before, s, is_leaf),
    ensures
        spec_sum_slot_totals(after, n, is_leaf)
            == spec_sum_slot_totals(before, n, is_leaf)
                - page_slot_total(before, idx, is_leaf)
                + page_slot_total(after, idx, is_leaf),
    decreases n,
{
    if n - 1 == idx {
        lemma_sum_slot_totals_eq(before, after, n - 1, is_leaf);
    } else {
        lemma_sum_slot_totals_update(before, after, n - 1, idx, is_leaf);
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_above_init(orig_page: Seq<u8>, k: int, n: int, orig_free_hi: int, psize: int, is_leaf: bool)
    requires
        0 <= k <= n,
        page_slots_in_bounds(orig_page, n, orig_free_hi, psize, is_leaf),
    ensures
        spec_sum_above(orig_page, k, psize, is_leaf) == 0,
    decreases k,
{
    reveal(spec_sum_above);
    if k > 0 {
        lemma_sum_above_init(orig_page, k - 1, n, orig_free_hi, psize, is_leaf);
        let s = k - 1;
        if page_slot_total(orig_page, s, is_leaf) > 0 {
            assert(page_slot_off(orig_page, s, is_leaf) + page_slot_total(orig_page, s, is_leaf) <= psize);
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_batch_below_all(orig_page: Seq<u8>, batch: [u16; COMPACT_BATCH], j: int, n: int, is_leaf: bool)
    requires
        0 <= j <= COMPACT_BATCH,
        forall|q: int| 0 <= q < j ==> (#[trigger] batch[q] as int) < n,
    ensures
        spec_sum_batch_below(orig_page, batch, j, n, is_leaf) == spec_sum_batch(orig_page, batch, j, is_leaf),
    decreases j,
{
    if j > 0 {
        lemma_sum_batch_below_all(orig_page, batch, j - 1, n, is_leaf);
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_batch_below_step(orig_page: Seq<u8>, batch: [u16; COMPACT_BATCH], j: int, k: int, is_leaf: bool)
    requires
        0 <= j <= COMPACT_BATCH,
        forall|x: int, y: int| 0 <= x < y < j ==> batch[x] != batch[y],
    ensures
        spec_sum_batch_below(orig_page, batch, j, k + 1, is_leaf)
            == spec_sum_batch_below(orig_page, batch, j, k, is_leaf)
                + if batch_contains(batch, j, k) { page_slot_total(orig_page, k, is_leaf) } else { 0 },
    decreases j,
{
    if j > 0 {
        lemma_sum_batch_below_step(orig_page, batch, j - 1, k, is_leaf);
        if batch[j - 1] as int == k {
            assert(!batch_contains(batch, j - 1, k));
            assert(batch_contains(batch, j, k));
        } else {
            assert(batch_contains(batch, j, k) == batch_contains(batch, j - 1, k));
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_batch_below_zero(orig_page: Seq<u8>, batch: [u16; COMPACT_BATCH], j: int, is_leaf: bool)
    requires 0 <= j <= COMPACT_BATCH,
    ensures spec_sum_batch_below(orig_page, batch, j, 0, is_leaf) == 0,
    decreases j,
{
    if j > 0 {
        lemma_sum_batch_below_zero(orig_page, batch, j - 1, is_leaf);
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_above_step_ind(
    orig_page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    cnt: int,
    k: int,
    n: int,
    old_upper: int,
    next_upper: int,
    is_leaf: bool,
)
    requires
        0 <= k <= n,
        1 <= cnt <= COMPACT_BATCH,
        next_upper < old_upper,
        forall|x: int, y: int| 0 <= x < y < cnt ==> batch[x] != batch[y],
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(orig_page, idx, is_leaf) > 0
            &&& next_upper <= page_slot_off(orig_page, idx, is_leaf) < old_upper
        },
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            && next_upper <= page_slot_off(orig_page, s, is_leaf) < old_upper
            ==> exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s,
    ensures
        spec_sum_above(orig_page, k, next_upper, is_leaf)
            == spec_sum_above(orig_page, k, old_upper, is_leaf)
                + spec_sum_batch_below(orig_page, batch, cnt, k, is_leaf),
    decreases k,
{
    reveal(spec_sum_above);
    if k == 0 {
        lemma_sum_batch_below_zero(orig_page, batch, cnt, is_leaf);
    } else {
        lemma_sum_above_step_ind(orig_page, batch, cnt, k - 1, n, old_upper, next_upper, is_leaf);
        lemma_sum_batch_below_step(orig_page, batch, cnt, k - 1, is_leaf);
        let s = k - 1;
        let tot = page_slot_total(orig_page, s, is_leaf);
        let off = page_slot_off(orig_page, s, is_leaf);
        if tot > 0 && next_upper <= off < old_upper {
            let q = choose|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s;
            assert(batch[q] as int == s);
            assert(batch_contains(batch, cnt, s));
        } else {
            if batch_contains(batch, cnt, s) {
                let q = choose|q: int| 0 <= q < cnt && (#[trigger] batch[q] as int) == s;
                assert(page_slot_total(orig_page, batch[q] as int, is_leaf) > 0);
                assert(false);
            }
            assert(!batch_contains(batch, cnt, s));
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_sum_above_eq_total(orig_page: Seq<u8>, k: int, n: int, upper_bound: int, is_leaf: bool)
    requires
        0 <= k <= n,
        page_dir_end(n, is_leaf) <= orig_page.len(),
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            ==> page_slot_off(orig_page, s, is_leaf) >= upper_bound,
    ensures
        spec_sum_above(orig_page, k, upper_bound, is_leaf) == spec_sum_slot_totals(orig_page, k, is_leaf),
    decreases k,
{
    reveal(spec_sum_above);
    if k > 0 {
        lemma_sum_above_eq_total(orig_page, k - 1, n, upper_bound, is_leaf);
        lemma_page_slot_total_nonneg(orig_page, k - 1, is_leaf);
    }
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_slide_batch_sum(
    orig_page: Seq<u8>,
    batch: [u16; COMPACT_BATCH],
    cnt: int,
    n: int,
    old_upper: int,
    next_upper: int,
    is_leaf: bool,
)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        next_upper < old_upper,
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(orig_page, idx, is_leaf) > 0
            &&& next_upper <= page_slot_off(orig_page, idx, is_leaf) < old_upper
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
                > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf),
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            && next_upper <= page_slot_off(orig_page, s, is_leaf) < old_upper
            ==> exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s,
    ensures
        spec_sum_above(orig_page, n, next_upper, is_leaf)
            == spec_sum_above(orig_page, n, old_upper, is_leaf)
                + spec_sum_batch(orig_page, batch, cnt, is_leaf),
{
    assert forall|x: int, y: int| 0 <= x < y < cnt implies batch[x] != batch[y] by {
        assert(page_slot_off(orig_page, batch[x] as int, is_leaf)
            > page_slot_off(orig_page, batch[y] as int, is_leaf));
    }
    lemma_sum_above_step_ind(orig_page, batch, cnt, n, n, old_upper, next_upper, is_leaf);
    lemma_sum_batch_below_all(orig_page, batch, cnt, n, is_leaf);
}

/// Slides one sorted descending batch of non-empty slots upward to `dest_end`.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn slide_batch_in_place(
    page: &mut [u8],
    batch: &[u16; COMPACT_BATCH],
    cnt: usize,
    dest_end_in: usize,
    is_leaf: bool,
    Ghost(n_entries): Ghost<u16>,
    Ghost(page_size): Ghost<u16>,
    Ghost(orig_page): Ghost<Seq<u8>>,
    Ghost(orig_free_hi): Ghost<u16>,
    Ghost(old_upper): Ghost<u16>,
    Ghost(next_upper): Ghost<u16>,
) -> (new_dest_end: usize)
    requires
        1 <= cnt <= COMPACT_BATCH,
        page_size >= MIN_PAGE_SIZE,
        old(page).len() == page_size as usize,
        orig_page.len() == page_size as usize,
        page_dir_end(n_entries as int, is_leaf) <= orig_free_hi as int <= next_upper as int,
        next_upper < old_upper <= page_size,
        old_upper as usize <= dest_end_in <= page_size as usize,
        page_slots_in_bounds(orig_page, n_entries as int, orig_free_hi as int, page_size as int, is_leaf),
        page_slots_non_overlapping(orig_page, n_entries as int, is_leaf),
        compact_partition_inv(old(page)@, orig_page, n_entries as int, old_upper as int, dest_end_in as int, page_size as int, is_leaf),
        compact_disjoint_inv(old(page)@, orig_page, n_entries as int, old_upper as int, is_leaf),
        page_slot_off(orig_page, batch[cnt as int - 1] as int, is_leaf) == next_upper as int,
        forall|p: int| 0 <= p < (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int })
            ==> #[trigger] old(page)@[p] == orig_page[p],
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            &&& 0 <= idx < n_entries as int
            &&& page_slot_total(orig_page, idx, is_leaf) > 0
            &&& page_slot_off(orig_page, idx, is_leaf) < old_upper as int
            &&& page_slot_off(orig_page, idx, is_leaf) >= next_upper as int
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
                > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf),
        forall|s: int| 0 <= s < n_entries as int && page_slot_total(orig_page, s, is_leaf) > 0
            && next_upper as int <= page_slot_off(orig_page, s, is_leaf) < old_upper as int
            ==> exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s,
    ensures
        final(page).len() == old(page).len(),
        orig_free_hi as usize <= next_upper as usize <= new_dest_end <= dest_end_in <= page_size as usize,
        new_dest_end as int == dest_end_in as int - (spec_sum_above(orig_page, n_entries as int, next_upper as int, is_leaf) - spec_sum_above(orig_page, n_entries as int, old_upper as int, is_leaf)),
        forall|p: int| 0 <= p < (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int })
            ==> #[trigger] final(page)@[p] == orig_page[p],
        compact_partition_inv(final(page)@, orig_page, n_entries as int, next_upper as int, new_dest_end as int, page_size as int, is_leaf),
        compact_disjoint_inv(final(page)@, orig_page, n_entries as int, next_upper as int, is_leaf),
    no_unwind
{
    let ghost n = n_entries as usize;
    let ghost psize = page_size as usize;
    let ghost pre_page = page@;
    let ghost hdr_len: int = if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int };
    let ghost dir_end: int = page_dir_end(n as int, is_leaf);
    let mut dest_end = dest_end_in;
    let ghost mut prev_orig: usize = old_upper as usize;

    proof {
        reveal(compact_partition_inv);
        assert forall|q: int| 0 <= q < cnt implies
            page_slot_off(pre_page, #[trigger] batch[q] as int, is_leaf)
                == page_slot_off(orig_page, batch[q] as int, is_leaf)
            && page_slot_total(pre_page, batch[q] as int, is_leaf)
                == page_slot_total(orig_page, batch[q] as int, is_leaf)
            && page_slot_off(orig_page, batch[q] as int, is_leaf)
                + page_slot_total(orig_page, batch[q] as int, is_leaf) <= old_upper as int
        by {};
    }

    let mut j: usize = 0;
    while j < cnt
        invariant
            j <= cnt <= COMPACT_BATCH,
            n == n_entries as usize,
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            page.len() == psize,
            pre_page.len() == psize,
            orig_page.len() == psize,
            hdr_len == (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int }),
            dir_end == page_dir_end(n as int, is_leaf),
            dir_end <= orig_free_hi as usize <= next_upper as usize <= prev_orig <= dest_end <= dest_end_in <= psize,
            dest_end as int == dest_end_in as int - spec_sum_batch(orig_page, *batch, j as int, is_leaf),
            next_upper < old_upper <= page_size,
            page_slots_non_overlapping(orig_page, n as int, is_leaf),
            forall|p: int| 0 <= p < hdr_len ==> #[trigger] page@[p] == orig_page[p],
            forall|q: int| 0 <= q < cnt ==> {
                let idx = #[trigger] batch[q] as int;
                &&& 0 <= idx < n
                &&& page_slot_total(orig_page, idx, is_leaf) > 0
                &&& page_slot_off(orig_page, idx, is_leaf) < old_upper as int
                &&& page_slot_off(orig_page, idx, is_leaf) >= next_upper as int
                &&& page_slot_total(pre_page, idx, is_leaf) == page_slot_total(orig_page, idx, is_leaf)
            },
            forall|x: int, y: int| 0 <= x < y < cnt ==>
                page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
                    > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf),
            forall|q: int| j <= q < cnt ==>
                page_slot_off(page@, #[trigger] batch[q] as int, is_leaf)
                    == page_slot_off(orig_page, batch[q] as int, is_leaf)
                && page_slot_off(orig_page, batch[q] as int, is_leaf)
                    + page_slot_total(orig_page, batch[q] as int, is_leaf) <= prev_orig,
            forall|q: int| 0 <= q < j ==> {
                let idx = #[trigger] batch[q] as int;
                dest_end <= page_slot_off(page@, idx, is_leaf)
                    && page_slot_off(page@, idx, is_leaf) + page_slot_total(page@, idx, is_leaf) <= dest_end_in
            },
            forall|x: int, y: int| 0 <= x < y < j ==>
                page_slot_off(page@, #[trigger] batch[y] as int, is_leaf)
                    + page_slot_total(page@, batch[y] as int, is_leaf)
                <= page_slot_off(page@, #[trigger] batch[x] as int, is_leaf),
            forall|s: int| 0 <= s < n ==>
                #[trigger] page_slot_total(page@, s, is_leaf) == page_slot_total(pre_page, s, is_leaf),
            forall|s: int| 0 <= s < n && !batch_contains(*batch, j as int, s)
                ==> #[trigger] page_slot_off(page@, s, is_leaf) == page_slot_off(pre_page, s, is_leaf),
        decreases cnt - j,
    {
        let sidx = batch[j] as usize;
        let (off, total) = read_slot_off_total(page, sidx, is_leaf);
        let off_u = off as usize;
        proof {
            assert(off_u == page_slot_off(orig_page, sidx as int, is_leaf));
            assert(off_u + total <= prev_orig <= dest_end);
            assert(next_upper as usize <= off_u);
        }
        let new_off = dest_end - total;
        slide_one_slot(page, sidx, off_u, total, new_off, is_leaf, Ghost(n));
        dest_end = new_off;
        proof {
            prev_orig = off_u;
            assert forall|q: int| j + 1 <= q < cnt implies
                page_slot_off(page@, #[trigger] batch[q] as int, is_leaf)
                    == page_slot_off(orig_page, batch[q] as int, is_leaf)
                && page_slot_off(orig_page, batch[q] as int, is_leaf)
                    + page_slot_total(orig_page, batch[q] as int, is_leaf) <= prev_orig
            by {
                let qi = batch[q] as int;
                assert(qi != sidx as int);
                assert(page_slot_off(orig_page, qi, is_leaf) < off_u);
                assert(page_slot_off(orig_page, qi, is_leaf) + page_slot_total(orig_page, qi, is_leaf) <= off_u);
            }
            assert forall|s: int| 0 <= s < n && !batch_contains(*batch, j as int + 1, s) implies
                #[trigger] page_slot_off(page@, s, is_leaf) == page_slot_off(pre_page, s, is_leaf)
            by {
                assert(!batch_contains(*batch, j as int, s));
                assert(s != sidx as int);
            }
        }
        j += 1;
    }

    proof {
        lemma_slide_batch_post(
            pre_page, page@, orig_page, *batch, cnt as int, n as int,
            old_upper as int, next_upper as int, dest_end_in as int, dest_end as int, psize as int, is_leaf,
        );
        lemma_slide_batch_sum(
            orig_page, *batch, cnt as int, n as int,
            old_upper as int, next_upper as int, is_leaf,
        );
    }
    dest_end
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_compact_batch_pre(
    page: Seq<u8>,
    orig_page: Seq<u8>,
    pre_sort: [u16; COMPACT_BATCH],
    batch: [u16; COMPACT_BATCH],
    cnt: int,
    n: int,
    orig_free_hi: u16,
    upper_bound: u16,
    next_upper: u16,
    dest_end: int,
    psize: int,
    ub_key: u32,
    min_key: u32,
    is_leaf: bool,
)
    requires
        0 <= n,
        1 <= cnt <= COMPACT_BATCH,
        orig_free_hi as int <= upper_bound as int <= dest_end <= psize,
        ub_key as int == slot_sort_key(upper_bound as int, 0),
        next_upper as int == page_slot_off(page, batch[cnt - 1] as int, is_leaf),
        page_slots_in_bounds(orig_page, n, orig_free_hi as int, psize, is_leaf),
        page_slots_non_overlapping(orig_page, n, is_leaf),
        compact_partition_inv(page, orig_page, n, upper_bound as int, dest_end, psize, is_leaf),
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] pre_sort[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(page, idx, is_leaf) > 0
            &&& slot_sort_key(page_slot_off(page, idx, is_leaf), idx) < ub_key as int
            &&& slot_sort_key(page_slot_off(page, idx, is_leaf), idx) >= min_key as int
        },
        exists|q: int| 0 <= q < cnt
            && slot_sort_key(page_slot_off(page, #[trigger] pre_sort[q] as int, is_leaf), pre_sort[q] as int) == min_key as int,
        forall|s: int| 0 <= s < n && page_slot_total(page, s, is_leaf) > 0
            && slot_sort_key(page_slot_off(page, s, is_leaf), s) < ub_key as int
            && (cnt < COMPACT_BATCH || slot_sort_key(page_slot_off(page, s, is_leaf), s) >= min_key as int)
            ==> exists|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == s,
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            slot_sort_key(page_slot_off(page, #[trigger] batch[x] as int, is_leaf), batch[x] as int)
                > slot_sort_key(page_slot_off(page, #[trigger] batch[y] as int, is_leaf), batch[y] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(batch, cnt, #[trigger] pre_sort[j] as int),
        forall|j: int| 0 <= j < cnt ==> batch_contains(pre_sort, cnt, #[trigger] batch[j] as int),
        n <= 65535,
    ensures
        orig_free_hi <= next_upper < upper_bound,
        page_slot_off(orig_page, batch[cnt - 1] as int, is_leaf) == next_upper as int,
        forall|q: int| 0 <= q < cnt ==> {
            let idx = #[trigger] batch[q] as int;
            &&& 0 <= idx < n
            &&& page_slot_total(orig_page, idx, is_leaf) > 0
            &&& page_slot_off(orig_page, idx, is_leaf) < upper_bound as int
            &&& page_slot_off(orig_page, idx, is_leaf) >= next_upper as int
        },
        forall|x: int, y: int| 0 <= x < y < cnt ==>
            page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
                > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf),
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            && next_upper as int <= page_slot_off(orig_page, s, is_leaf) < upper_bound as int
            ==> exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s,
        cnt < COMPACT_BATCH ==> (forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            ==> page_slot_off(orig_page, s, is_leaf) >= next_upper as int),
{
    reveal(compact_partition_inv);
    let last_idx = batch[cnt - 1] as int;
    let mj0 = choose|q: int| 0 <= q < cnt
        && slot_sort_key(page_slot_off(page, #[trigger] pre_sort[q] as int, is_leaf), pre_sort[q] as int) == min_key as int;
    assert(batch_contains(batch, cnt, pre_sort[mj0] as int));
    let mj = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[mj0] as int;
    if mj < cnt - 1 {
        assert(slot_sort_key(page_slot_off(page, batch[mj] as int, is_leaf), batch[mj] as int)
            > slot_sort_key(page_slot_off(page, batch[cnt - 1] as int, is_leaf), batch[cnt - 1] as int));
        assert(batch_contains(pre_sort, cnt, batch[cnt - 1] as int));
        let l0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre_sort[i] as int) == batch[cnt - 1] as int;
        assert(slot_sort_key(page_slot_off(page, pre_sort[l0] as int, is_leaf), pre_sort[l0] as int) >= min_key as int);
        assert(false);
    }
    assert(slot_sort_key(next_upper as int, last_idx) == min_key as int);
    assert forall|q: int| 0 <= q < cnt implies {
        let idx = #[trigger] batch[q] as int;
        &&& 0 <= idx < n
        &&& page_slot_total(orig_page, idx, is_leaf) > 0
        &&& page_slot_off(orig_page, idx, is_leaf) < upper_bound as int
        &&& page_slot_off(orig_page, idx, is_leaf) >= next_upper as int
    } by {
        let idx = batch[q] as int;
        assert(batch_contains(pre_sort, cnt, batch[q] as int));
        let p0 = choose|i: int| 0 <= i < cnt && (#[trigger] pre_sort[i] as int) == batch[q] as int;
        assert(slot_sort_key(page_slot_off(page, idx, is_leaf), idx) < ub_key as int);
        lemma_slot_sort_key_ub(page_slot_off(page, idx, is_leaf), idx, upper_bound as int);
        assert(page_slot_off(page, idx, is_leaf) < upper_bound as int);
        assert(page_slot_off(orig_page, idx, is_leaf) < upper_bound as int);
        assert(page_slot_off(orig_page, idx, is_leaf) == page_slot_off(page, idx, is_leaf));
        assert(slot_sort_key(page_slot_off(page, idx, is_leaf), idx) >= min_key as int);
        lemma_slot_sort_key_order(page_slot_off(page, idx, is_leaf), idx, next_upper as int, last_idx);
    }
    assert(page_slot_off(orig_page, last_idx, is_leaf) == next_upper as int);
    assert(orig_free_hi <= next_upper < upper_bound);
    assert forall|x: int, y: int| 0 <= x < y < cnt implies
        page_slot_off(orig_page, #[trigger] batch[x] as int, is_leaf)
            > page_slot_off(orig_page, #[trigger] batch[y] as int, is_leaf)
    by {
        let ix = batch[x] as int;
        let iy = batch[y] as int;
        lemma_slot_sort_key_order(page_slot_off(orig_page, ix, is_leaf), ix, page_slot_off(orig_page, iy, is_leaf), iy);
        assert(ix != iy);
        assert(page_slot_off(orig_page, ix, is_leaf) != page_slot_off(orig_page, iy, is_leaf));
    }
    assert forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
        && next_upper as int <= page_slot_off(orig_page, s, is_leaf) < upper_bound as int
        implies exists|q: int| 0 <= q < cnt && #[trigger] batch[q] as int == s
    by {
        assert(page_slot_off(page, s, is_leaf) == page_slot_off(orig_page, s, is_leaf));
        lemma_slot_sort_key_ub(page_slot_off(page, s, is_leaf), s, upper_bound as int);
        assert(slot_sort_key(page_slot_off(page, s, is_leaf), s) < ub_key as int);
        if page_slot_off(orig_page, s, is_leaf) == next_upper as int {
            assert(s == last_idx);
            assert(batch[cnt - 1] as int == s);
        } else {
            lemma_slot_sort_key_order(next_upper as int, last_idx, page_slot_off(page, s, is_leaf), s);
            assert(slot_sort_key(page_slot_off(page, s, is_leaf), s) > min_key as int);
            let q0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == s;
            assert(batch_contains(batch, cnt, pre_sort[q0] as int));
            let q = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[q0] as int;
            assert(batch[q] as int == s);
        }
    }
    if cnt < COMPACT_BATCH {
        assert forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            implies page_slot_off(orig_page, s, is_leaf) >= next_upper as int
        by {
            if page_slot_off(orig_page, s, is_leaf) < next_upper as int {
                assert(page_slot_off(page, s, is_leaf) == page_slot_off(orig_page, s, is_leaf));
                lemma_slot_sort_key_ub(page_slot_off(page, s, is_leaf), s, upper_bound as int);
                assert(slot_sort_key(page_slot_off(page, s, is_leaf), s) < ub_key as int);
                let q0 = choose|q: int| 0 <= q < cnt && #[trigger] pre_sort[q] as int == s;
                assert(batch_contains(batch, cnt, pre_sort[q0] as int));
                let q = choose|i: int| 0 <= i < cnt && (#[trigger] batch[i] as int) == pre_sort[q0] as int;
                assert(page_slot_off(orig_page, batch[q] as int, is_leaf) >= next_upper as int);
            }
        }
    }
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_compact_finish(
    page: Seq<u8>,
    orig_page: Seq<u8>,
    n: int,
    upper_bound: int,
    dest_end: int,
    psize: int,
    is_leaf: bool,
)
    requires
        0 <= n,
        page_dir_end(n, is_leaf) <= orig_page.len(),
        dest_end == psize - spec_sum_above(orig_page, n, upper_bound, is_leaf),
        compact_partition_inv(page, orig_page, n, upper_bound, dest_end, psize, is_leaf),
        compact_disjoint_inv(page, orig_page, n, upper_bound, is_leaf),
        forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
            ==> page_slot_off(orig_page, s, is_leaf) >= upper_bound,
    ensures
        dest_end == psize - spec_sum_slot_totals(orig_page, n, is_leaf),
        spec_sum_slot_totals(page, n, is_leaf) == spec_sum_slot_totals(orig_page, n, is_leaf),
        page_slots_in_bounds(page, n, dest_end, psize, is_leaf),
        page_slots_non_overlapping(page, n, is_leaf),
        forall|s: int| 0 <= s < n ==>
            page_slot_total(page, s, is_leaf) == page_slot_total(orig_page, s, is_leaf),
{
    reveal(compact_partition_inv);
    reveal(compact_disjoint_inv);
    lemma_sum_above_eq_total(orig_page, n, n, upper_bound, is_leaf);
    lemma_sum_slot_totals_eq(page, orig_page, n, is_leaf);
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_compact_init(
    orig_page: Seq<u8>,
    n: int,
    orig_free_hi: u16,
    psize: int,
    is_leaf: bool,
)
    requires
        0 <= n,
        page_slots_in_bounds(orig_page, n, orig_free_hi as int, psize, is_leaf),
    ensures
        spec_sum_above(orig_page, n, psize, is_leaf) == 0,
        compact_partition_inv(orig_page, orig_page, n, psize, psize, psize, is_leaf),
        compact_disjoint_inv(orig_page, orig_page, n, psize, is_leaf),
{
    reveal(compact_partition_inv);
    reveal(compact_disjoint_inv);
    lemma_sum_above_init(orig_page, n, n, orig_free_hi as int, psize, is_leaf);
}

#[cfg(verus_only)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
proof fn lemma_compact_zero_cnt(
    page: Seq<u8>,
    orig_page: Seq<u8>,
    n: int,
    upper_bound: u16,
    ub_key: u32,
    dest_end: int,
    psize: int,
    is_leaf: bool,
)
    requires
        0 <= n <= 65535,
        page_dir_end(n, is_leaf) <= orig_page.len(),
        ub_key as int == slot_sort_key(upper_bound as int, 0),
        dest_end == psize - spec_sum_above(orig_page, n, upper_bound as int, is_leaf),
        compact_partition_inv(page, orig_page, n, upper_bound as int, dest_end, psize, is_leaf),
        compact_disjoint_inv(page, orig_page, n, upper_bound as int, is_leaf),
        forall|k: int| 0 <= k < n && page_slot_total(page, k, is_leaf) > 0
            && slot_sort_key(page_slot_off(page, k, is_leaf), k) < ub_key as int
            ==> false,
    ensures
        dest_end == psize - spec_sum_slot_totals(orig_page, n, is_leaf),
        spec_sum_slot_totals(page, n, is_leaf) == spec_sum_slot_totals(orig_page, n, is_leaf),
        page_slots_in_bounds(page, n, dest_end, psize, is_leaf),
        page_slots_non_overlapping(page, n, is_leaf),
        forall|s: int| 0 <= s < n ==>
            page_slot_total(page, s, is_leaf) == page_slot_total(orig_page, s, is_leaf),
{
    reveal(compact_partition_inv);
    reveal(compact_disjoint_inv);
    assert forall|s: int| 0 <= s < n && page_slot_total(orig_page, s, is_leaf) > 0
        implies page_slot_off(orig_page, s, is_leaf) >= upper_bound as int
    by {
        if page_slot_off(orig_page, s, is_leaf) < upper_bound as int {
            assert(page_slot_off(page, s, is_leaf) == page_slot_off(orig_page, s, is_leaf));
            lemma_slot_sort_key_ub(page_slot_off(page, s, is_leaf), s, upper_bound as int);
            assert(slot_sort_key(page_slot_off(page, s, is_leaf), s) < ub_key as int);
            assert(false);
        }
    }
    lemma_sum_above_eq_total(orig_page, n, n, upper_bound as int, is_leaf);
    lemma_sum_slot_totals_eq(page, orig_page, n, is_leaf);
}

/// Shared infallible multi-pass `[u16; 64]` (128 B stack) in-place compactor
/// using `crate::moves::move_bytes`. Slides all non-empty payloads in `0..n`
/// upward toward `page_size` in descending offset order and updates each slot's
/// offset field (leaving header and non-offset slot fields untouched).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn compact_slots_in_place(
    page: &mut [u8],
    n_entries: u16,
    page_size: u16,
    is_leaf: bool,
    Ghost(orig_free_hi): Ghost<u16>,
) -> (new_free_hi: u16)
    requires
        page_size >= MIN_PAGE_SIZE,
        old(page).len() == page_size as usize,
        page_dir_end(n_entries as int, is_leaf) <= orig_free_hi as int <= page_size as int,
        page_slots_in_bounds(old(page)@, n_entries as int, orig_free_hi as int, page_size as int, is_leaf),
        page_slots_non_overlapping(old(page)@, n_entries as int, is_leaf),
    ensures
        final(page).len() == old(page).len(),
        orig_free_hi as int <= new_free_hi as int <= page_size as int,
        new_free_hi as int == page_size as int - spec_sum_slot_totals(old(page)@, n_entries as int, is_leaf),
        spec_sum_slot_totals(final(page)@, n_entries as int, is_leaf) == spec_sum_slot_totals(old(page)@, n_entries as int, is_leaf),
        page_slots_in_bounds(final(page)@, n_entries as int, new_free_hi as int, page_size as int, is_leaf),
        page_slots_non_overlapping(final(page)@, n_entries as int, is_leaf),
        forall|p: int| 0 <= p < (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int })
            ==> #[trigger] final(page)@[p] == old(page)@[p],
        forall|s: int| 0 <= s < n_entries ==>
            page_slot_total(final(page)@, s, is_leaf) == page_slot_total(old(page)@, s, is_leaf),
    no_unwind
{
    let ghost n = n_entries as usize;
    let psize = page_size as usize;
    let ghost orig_page = page@;
    let ghost hdr_len: int = if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int };
    let ghost dir_end: int = page_dir_end(n as int, is_leaf);

    let mut upper_bound: u16 = page_size;
    let mut dest_end: usize = psize;
    let mut batch: [u16; COMPACT_BATCH] = zero_u16_64!();

    proof {
        lemma_compact_init(orig_page, n as int, orig_free_hi, psize as int, is_leaf);
    }

    loop
        invariant
            n == n_entries as usize,
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            page.len() == psize,
            orig_page == old(page)@,
            orig_page.len() == psize,
            hdr_len == (if is_leaf { LEAF_HEADER_LEN as int } else { INTERNAL_HEADER_LEN as int }),
            dir_end == page_dir_end(n as int, is_leaf),
            dir_end <= orig_free_hi as usize <= upper_bound as usize <= dest_end <= psize,
            dest_end as int == psize as int - spec_sum_above(orig_page, n as int, upper_bound as int, is_leaf),
            page_slots_in_bounds(orig_page, n as int, orig_free_hi as int, psize as int, is_leaf),
            page_slots_non_overlapping(orig_page, n as int, is_leaf),
            forall|p: int| 0 <= p < hdr_len ==> #[trigger] page@[p] == orig_page[p],
            compact_partition_inv(page@, orig_page, n as int, upper_bound as int, dest_end as int, psize as int, is_leaf),
            compact_disjoint_inv(page@, orig_page, n as int, upper_bound as int, is_leaf),
        decreases upper_bound,
    {
        let ub_key = make_sort_key(upper_bound, 0);
        let (cnt, _min_key) = select_top_k_key(page, n_entries, ub_key, is_leaf, &mut batch);
        let ghost min_key = _min_key;
        if cnt == 0 {
            proof {
                lemma_compact_zero_cnt(
                    page@, orig_page, n as int, upper_bound, ub_key, dest_end as int, psize as int, is_leaf,
                );
            }
            return dest_end as u16;
        }

        let ghost pre_sort = batch;
        sort_batch_desc_key(page, cnt, is_leaf, &mut batch, Ghost(n));
        let last_idx = batch[cnt - 1] as usize;
        let (next_upper, _) = read_slot_off_total(page, last_idx, is_leaf);

        proof {
            lemma_compact_batch_pre(
                page@, orig_page, pre_sort, batch, cnt as int, n as int,
                orig_free_hi, upper_bound, next_upper, dest_end as int, psize as int,
                ub_key, min_key, is_leaf,
            );
        }

        let ghost old_upper = upper_bound;
        dest_end = slide_batch_in_place(
            page, &batch, cnt, dest_end, is_leaf,
            Ghost(n_entries), Ghost(page_size), Ghost(orig_page),
            Ghost(orig_free_hi), Ghost(old_upper), Ghost(next_upper),
        );
        upper_bound = next_upper;

        if cnt < COMPACT_BATCH {
            proof {
                lemma_compact_finish(page@, orig_page, n as int, upper_bound as int, dest_end as int, psize as int, is_leaf);
            }
            return dest_end as u16;
        }
    }
}

// ============================================================================
// Layer 2B: Leaf & Internal Page Wrappers
// ============================================================================

/// Leaf header framing invariant.
pub open spec fn leaf_header_valid(page: Seq<u8>, page_size: u16) -> bool {
    &&& MIN_PAGE_SIZE <= page_size <= MAX_PAGE_SIZE
    &&& page.len() == page_size as int
    &&& page[0] == PAGE_KIND_LEAF
    &&& page[1] == 0
    &&& {
        let n = le_u16(page, 2);
        let free_lo = le_u16(page, 4);
        let free_hi = le_u16(page, 6);
        &&& free_lo == LEAF_HEADER_LEN as int + n * LEAF_SLOT_LEN as int
        &&& LEAF_HEADER_LEN as int <= free_lo <= free_hi <= page_size as int
    }
}

/// Internal page header framing invariant.
pub open spec fn internal_header_valid(page: Seq<u8>, page_size: u16, expected_level: u8, page_count: u32) -> bool {
    &&& MIN_PAGE_SIZE <= page_size <= MAX_PAGE_SIZE
    &&& page.len() == page_size as int
    &&& page[0] == PAGE_KIND_INTERNAL
    &&& page[1] == expected_level
    &&& expected_level >= 1
    &&& {
        let n_keys = le_u16(page, 2);
        let leftmost = le_word(page, 4);
        &&& n_keys >= 1
        &&& INTERNAL_HEADER_LEN as int + n_keys * INTERNAL_SLOT_LEN as int <= page_size as int
        &&& leftmost < page_count as int
    }
}

/// All internal slot right-child pointers are `< page_count`.
pub open spec fn internal_children_in_bounds(page: Seq<u8>, n_keys: int, page_count: u32) -> bool {
    forall|i: int| 0 <= i < n_keys ==>
        #[trigger] le_word(page, page_slot_base(i, false) + 4) < page_count as int
}

#[inline(always)]
fn read_leaf_slot(page: &[u8], idx: usize) -> (res: (u16, u16, u16))
    requires
        LEAF_HEADER_LEN as usize + (idx + 1) * LEAF_SLOT_LEN as usize <= page.len(),
    ensures
        res.0 as int == page_slot_off(page@, idx as int, true),
        res.1 as int == le_u16(page@, page_slot_base(idx as int, true) + 2),
        res.2 as int == le_u16(page@, page_slot_base(idx as int, true) + 4),
        res.1 as int + res.2 as int == page_slot_total(page@, idx as int, true),
    no_unwind
{
    proof {
        reveal(page_slot_off);
        reveal(page_slot_total);
        assert((LEAF_HEADER_LEN as int) + (idx as int) * (LEAF_SLOT_LEN as int) + (LEAF_SLOT_LEN as int) <= page.len())
            by(nonlinear_arith)
            requires LEAF_HEADER_LEN as int + (idx as int + 1) * LEAF_SLOT_LEN as int <= page.len(),
                LEAF_HEADER_LEN == 12, LEAF_SLOT_LEN == 6;
    }
    let base = (LEAF_HEADER_LEN as usize) + idx * (LEAF_SLOT_LEN as usize);
    (read_contained_u16(page, base), read_contained_u16(page, base + 2), read_contained_u16(page, base + 4))
}

#[inline(always)]
fn write_leaf_slot(page: &mut [u8], idx: usize, off: u16, klen: u16, vlen: u16)
    requires
        LEAF_HEADER_LEN as usize + (idx + 1) * LEAF_SLOT_LEN as usize <= old(page).len() <= u32::MAX,
    ensures
        final(page).len() == old(page).len(),
        page_slot_off(final(page)@, idx as int, true) == off as int,
        page_slot_total(final(page)@, idx as int, true) == klen as int + vlen as int,
        forall|p: int| 0 <= p < old(page).len()
            && !(page_slot_base(idx as int, true) <= p < page_slot_base(idx as int, true) + LEAF_SLOT_LEN as int)
            ==> #[trigger] final(page)@[p] == old(page)@[p],
        forall|k: int| 0 <= k && k != idx as int && page_slot_base(k + 1, true) <= old(page).len() ==>
            #[trigger] page_slot_off(final(page)@, k, true) == page_slot_off(old(page)@, k, true),
        forall|k: int| 0 <= k && k != idx as int && page_slot_base(k + 1, true) <= old(page).len() ==>
            #[trigger] page_slot_total(final(page)@, k, true) == page_slot_total(old(page)@, k, true),
    no_unwind
{
    proof {
        reveal(page_slot_off);
        reveal(page_slot_total);
        let plen = page.len();
        assert((LEAF_HEADER_LEN as int) + (idx as int) * (LEAF_SLOT_LEN as int) + (LEAF_SLOT_LEN as int) <= plen)
            by(nonlinear_arith)
            requires LEAF_HEADER_LEN as int + (idx as int + 1) * LEAF_SLOT_LEN as int <= plen,
                LEAF_HEADER_LEN == 12, LEAF_SLOT_LEN == 6;
    }
    let base = (LEAF_HEADER_LEN as usize) + idx * (LEAF_SLOT_LEN as usize);
    write_u16_le(page, base, off);
    write_u16_le(page, base + 2, klen);
    write_u16_le(page, base + 4, vlen);
    proof {
        assert forall|k: int| 0 <= k && k != idx as int && page_slot_base(k + 1, true) <= old(page).len() implies
            #[trigger] page_slot_off(final(page)@, k, true) == page_slot_off(old(page)@, k, true)
            && page_slot_total(final(page)@, k, true) == page_slot_total(old(page)@, k, true)
        by {
            let kb = page_slot_base(k, true);
            assert(kb + 6 <= base || base + 6 <= kb);
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_header_write_preserves_leaf_slots(before: Seq<u8>, after: Seq<u8>, n: int)
    requires
        before.len() == after.len(),
        LEAF_HEADER_LEN as int + n * LEAF_SLOT_LEN as int <= before.len(),
        forall|p: int| LEAF_HEADER_LEN as int <= p < before.len() ==> after[p] == before[p],
    ensures
        forall|k: int| 0 <= k < n ==>
            #[trigger] page_slot_off(after, k, true) == page_slot_off(before, k, true),
        forall|k: int| 0 <= k < n ==>
            #[trigger] page_slot_total(after, k, true) == page_slot_total(before, k, true),
{
    reveal(page_slot_off);
    reveal(page_slot_total);
    assert forall|k: int| 0 <= k < n implies
        #[trigger] page_slot_off(after, k, true) == page_slot_off(before, k, true)
        && page_slot_total(after, k, true) == page_slot_total(before, k, true)
    by {
        let kb = page_slot_base(k, true);
        assert(LEAF_HEADER_LEN as int <= kb && kb + 6 <= before.len());
    }
}

#[cfg(verus_only)]
proof fn lemma_header_write_preserves_internal_slots(before: Seq<u8>, after: Seq<u8>, n: int)
    requires
        before.len() == after.len(),
        INTERNAL_HEADER_LEN as int + n * INTERNAL_SLOT_LEN as int <= before.len(),
        forall|p: int| INTERNAL_HEADER_LEN as int <= p < before.len() ==> after[p] == before[p],
    ensures
        forall|k: int| 0 <= k < n ==>
            #[trigger] page_slot_off(after, k, false) == page_slot_off(before, k, false),
        forall|k: int| 0 <= k < n ==>
            #[trigger] page_slot_total(after, k, false) == page_slot_total(before, k, false),
{
    reveal(page_slot_off);
    reveal(page_slot_total);
    assert forall|k: int| 0 <= k < n implies
        #[trigger] page_slot_off(after, k, false) == page_slot_off(before, k, false)
        && page_slot_total(after, k, false) == page_slot_total(before, k, false)
    by {
        let kb = page_slot_base(k, false);
        assert(INTERNAL_HEADER_LEN as int <= kb && kb + 8 <= before.len());
    }
}

#[inline(always)]
fn read_internal_slot(page: &[u8], idx: usize) -> (res: (u16, u16, u32))
    requires
        INTERNAL_HEADER_LEN as usize + (idx + 1) * INTERNAL_SLOT_LEN as usize <= page.len(),
    ensures
        res.0 as int == page_slot_off(page@, idx as int, false),
        res.1 as int == page_slot_total(page@, idx as int, false),
        res.2 as int == le_word(page@, page_slot_base(idx as int, false) + 4),
    no_unwind
{
    proof {
        reveal(page_slot_off);
        reveal(page_slot_total);
        assert((INTERNAL_HEADER_LEN as int) + (idx as int) * (INTERNAL_SLOT_LEN as int) + (INTERNAL_SLOT_LEN as int) <= page.len())
            by(nonlinear_arith)
            requires INTERNAL_HEADER_LEN as int + (idx as int + 1) * INTERNAL_SLOT_LEN as int <= page.len(),
                INTERNAL_HEADER_LEN == 8, INTERNAL_SLOT_LEN == 8;
    }
    let base = (INTERNAL_HEADER_LEN as usize) + idx * (INTERNAL_SLOT_LEN as usize);
    (read_contained_u16(page, base), read_contained_u16(page, base + 2), read_contained_word(page, base + 4))
}

/// Validates leaf header, slot bounds, and pairwise non-overlap.
/// Returns `(n_entries, free_lo, total_payload_bytes)`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_leaf_layout(page: &[u8], page_size: u16) -> (result: Result<(u16, u16, u16)>)
    ensures
        match result {
            Ok((n, free_lo, total_bytes)) => {
                let free_hi = le_u16(page@, 6);
                &&& leaf_header_valid(page@, page_size)
                &&& n as int == le_u16(page@, 2)
                &&& free_lo as int == le_u16(page@, 4)
                &&& page_slots_in_bounds(page@, n as int, free_hi, page_size as int, true)
                &&& page_slots_non_overlapping(page@, n as int, true)
                &&& total_bytes as int == spec_sum_slot_totals(page@, n as int, true)
                &&& total_bytes as int <= page_size as int - free_hi
            }
            Err(_) => true,
        },
    no_unwind
{
    if !is_valid_page_size(page_size) || page.len() != page_size as usize {
        return Err(Error::new(ErrorKind::InvalidBoundary, 0));
    }
    if page[0] != PAGE_KIND_LEAF || page[1] != 0 {
        return Err(Error::new(ErrorKind::InvalidTag, 0));
    }
    let n_entries = read_contained_u16(page, 2);
    let free_lo = read_contained_u16(page, 4);
    let free_hi = read_contained_u16(page, 6);
    let expected_lo = (LEAF_HEADER_LEN as usize) + (n_entries as usize) * (LEAF_SLOT_LEN as usize);
    if expected_lo != free_lo as usize || free_lo > free_hi || free_hi > page_size {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }

    let n = n_entries as usize;
    let psize = page_size as usize;
    let mut total_payload: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_entries as usize,
            psize == page_size as usize,
            leaf_header_valid(page@, page_size),
            free_lo as int == le_u16(page@, 4),
            free_hi as int == le_u16(page@, 6),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page.len(),
            total_payload as int == spec_sum_slot_totals(page@, i as int, true),
            total_payload <= psize - free_hi as usize,
            page_slots_in_bounds(page@, i as int, free_hi as int, psize as int, true),
        decreases n - i,
    {
        let (off, klen, vlen) = read_leaf_slot(page, i);
        let total = (klen as usize) + (vlen as usize);
        let at = (LEAF_HEADER_LEN as usize + i * LEAF_SLOT_LEN as usize) as u32;
        if total > 0 {
            if off < free_hi || (off as usize) + total > psize || total > (psize - free_hi as usize) - total_payload {
                return Err(Error::new(ErrorKind::InvalidBoundary, at));
            }
            total_payload += total;
        } else if off > page_size {
            return Err(Error::new(ErrorKind::InvalidBoundary, at));
        }
        i += 1;
    }

    let res = verify_slots_non_overlap(page, n_entries, Ghost(free_hi), page_size, true);
    tri!(res);
    Ok((n_entries, free_lo, total_payload as u16))
}

/// Verifies a slotted leaf page's header, bounds, strictly sorted keys,
/// optional UTF-8 key validity, and pairwise non-overlapping payloads.
///
/// Returns `Ok(n_entries)` on success. Uses at most a `[u16; 64]` (128 B) stack
/// window regardless of entry count.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn verify_leaf_page(page: &[u8], page_size: u16, check_utf8_keys: bool) -> (result: Result<u16>)
    ensures
        match result {
            Ok(n) => {
                &&& leaf_header_valid(page@, page_size)
                &&& n as int == le_u16(page@, 2)
                &&& page_slots_in_bounds(page@, n as int, le_u16(page@, 6), page_size as int, true)
                &&& page_slots_non_overlapping(page@, n as int, true)
            }
            Err(_) => true,
        },
    no_unwind
{
    let (n_entries, _free_lo, _total_bytes) = tri!(verify_leaf_layout(page, page_size));
    let n = n_entries as usize;
    let mut prev_start: usize = 0;
    let mut prev_end: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_entries as usize,
            leaf_header_valid(page@, page_size),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, le_u16(page@, 6), page_size as int, true),
            prev_start <= prev_end <= page.len(),
        decreases n - i,
    {
        let (off, klen, _vlen) = read_leaf_slot(page, i);
        let ks = off as usize;
        let ke = ks + (klen as usize);
        let kbytes = slice_range(page, ks, ke);
        if check_utf8_keys {
            tri!(check_utf8_slice(kbytes, ks as u32));
        }
        if i > 0 {
            let pbytes = slice_range(page, prev_start, prev_end);
            match compare_lex_bytes(pbytes, kbytes) {
                Ordering::Less => {}
                Ordering::Equal => return Err(Error::new(ErrorKind::DuplicateKey, ks as u32)),
                Ordering::Greater => return Err(Error::new(ErrorKind::UnsortedKeys, ks as u32)),
            }
        }
        prev_start = ks;
        prev_end = ke;
        i += 1;
    }
    Ok(n_entries)
}

/// Infallible leaf compaction wrapper over `compact_slots_in_place`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn compact_leaf_raw(page: &mut [u8], page_size: u16) -> (new_free_hi: u16)
    requires
        leaf_header_valid(old(page)@, page_size),
        page_slots_in_bounds(old(page)@, le_u16(old(page)@, 2), le_u16(old(page)@, 6), page_size as int, true),
        page_slots_non_overlapping(old(page)@, le_u16(old(page)@, 2), true),
    ensures
        final(page).len() == old(page).len(),
        leaf_header_valid(final(page)@, page_size),
        le_u16(final(page)@, 2) == le_u16(old(page)@, 2),
        le_u16(final(page)@, 4) == le_u16(old(page)@, 4),
        le_u16(final(page)@, 6) == new_free_hi as int,
        le_word(final(page)@, 8) == le_word(old(page)@, 8),
        le_u16(old(page)@, 6) <= new_free_hi as int <= page_size as int,
        new_free_hi as int == page_size as int - spec_sum_slot_totals(old(page)@, le_u16(old(page)@, 2), true),
        page_slots_in_bounds(final(page)@, le_u16(final(page)@, 2), new_free_hi as int, page_size as int, true),
        page_slots_non_overlapping(final(page)@, le_u16(final(page)@, 2), true),
    no_unwind
{
    let n_entries = read_contained_u16(page, 2);
    let _free_lo = read_contained_u16(page, 4);
    let _orig_free_hi = read_contained_u16(page, 6);
    let ghost free_lo = _free_lo;
    let ghost orig_free_hi = _orig_free_hi;
    let new_free_hi = compact_slots_in_place(page, n_entries, page_size, true, Ghost(orig_free_hi));

    // Normalize zero-length slots to `new_free_hi`.
    let n = n_entries as usize;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_entries as usize,
            page.len() == page_size as usize,
            page@[0] == PAGE_KIND_LEAF && page@[1] == 0,
            le_u16(page@, 2) == n_entries as int,
            le_u16(page@, 4) == free_lo as int,
            le_word(page@, 8) == le_word(old(page)@, 8),
            LEAF_HEADER_LEN as int + n * LEAF_SLOT_LEN as int == free_lo as int,
            free_lo <= orig_free_hi <= new_free_hi <= page_size,
            page_slots_in_bounds(page@, n as int, new_free_hi as int, page_size as int, true),
            page_slots_non_overlapping(page@, n as int, true),
        decreases n - i,
    {
        let (_, klen, vlen) = read_leaf_slot(page, i);
        if klen == 0 && vlen == 0 {
            write_leaf_slot(page, i, new_free_hi, 0, 0);
        }
        i += 1;
    }

    let ghost pre_hdr = page@;
    write_u16_le(page, 6, new_free_hi);
    proof {
        lemma_header_write_preserves_leaf_slots(pre_hdr, page@, n as int);
    }
    new_free_hi
}

/// Compacts a slotted leaf page in place, reclaiming all dead heap bytes
/// without allocating a full-page stack buffer (uses `[u16; 64]` = 128 B stack).
///
/// Validates header, slot bounds, sorted keys, and non-overlap before mutating
/// any byte (zero writes on `Err`).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn compact_leaf_in_place(page: &mut [u8], page_size: u16) -> (result: Result<()>)
    ensures
        result.is_err() ==> final(page)@ == old(page)@,
    no_unwind
{
    let _ = tri!(verify_leaf_page(page, page_size, false));
    let _ = compact_leaf_raw(page, page_size);
    Ok(())
}

/// Validates internal page header, child bounds, key bounds, and pairwise non-overlap.
/// Returns `(n_keys, min_key_off, total_key_bytes)`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_internal_layout(
    page: &[u8],
    page_size: u16,
    expected_level: u8,
    page_count: u32,
) -> (result: Result<(u16, u16, u16)>)
    requires expected_level >= 1,
    ensures
        match result {
            Ok((n_keys, min_off, total_bytes)) => {
                let dir_end = INTERNAL_HEADER_LEN as int + n_keys as int * INTERNAL_SLOT_LEN as int;
                &&& internal_header_valid(page@, page_size, expected_level, page_count)
                &&& n_keys as int == le_u16(page@, 2)
                &&& dir_end <= min_off as int <= page_size as int
                &&& total_bytes as int == spec_sum_slot_totals(page@, n_keys as int, false)
                &&& total_bytes as int <= page_size as int - min_off as int
                &&& page_slots_in_bounds(page@, n_keys as int, min_off as int, page_size as int, false)
                &&& internal_children_in_bounds(page@, n_keys as int, page_count)
                &&& page_slots_non_overlapping(page@, n_keys as int, false)
            }
            Err(_) => true,
        },
    no_unwind
{
    if !is_valid_page_size(page_size) || page.len() != page_size as usize {
        return Err(Error::new(ErrorKind::InvalidBoundary, 0));
    }
    if page[0] != PAGE_KIND_INTERNAL {
        return Err(Error::new(ErrorKind::InvalidTag, 0));
    }
    if page[1] != expected_level {
        return Err(Error::new(ErrorKind::InvalidBoundary, 1));
    }
    let n_keys = read_contained_u16(page, 2);
    let leftmost = read_contained_word(page, 4);
    let psize = page_size as usize;
    let dir_end = (INTERNAL_HEADER_LEN as usize) + (n_keys as usize) * (INTERNAL_SLOT_LEN as usize);
    if n_keys == 0 || dir_end > psize {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    if leftmost >= page_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }

    let n = n_keys as usize;
    let mut min_off: u16 = page_size;
    let mut total_bytes: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_keys as usize,
            psize == page_size as usize,
            dir_end == INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize,
            dir_end <= page.len(),
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            dir_end <= min_off as usize <= psize,
            total_bytes as int == spec_sum_slot_totals(page@, i as int, false),
            total_bytes <= psize - dir_end,
            page_slots_in_bounds(page@, i as int, min_off as int, psize as int, false),
            internal_children_in_bounds(page@, i as int, page_count),
        decreases n - i,
    {
        let (off, klen, child) = read_internal_slot(page, i);
        let slot_at = (INTERNAL_HEADER_LEN as usize + i * INTERNAL_SLOT_LEN as usize) as u32;
        if child >= page_count {
            return Err(Error::new(ErrorKind::InvalidBoundary, slot_at + 4));
        }
        if klen > 0 {
            if (off as usize) < dir_end || (off as usize) + (klen as usize) > psize
                || (klen as usize) > (psize - dir_end) - total_bytes
            {
                return Err(Error::new(ErrorKind::InvalidBoundary, slot_at));
            }
            if off < min_off {
                min_off = off;
            }
            total_bytes += klen as usize;
        } else if off > page_size {
            return Err(Error::new(ErrorKind::InvalidBoundary, slot_at));
        }
        i += 1;
    }
    if total_bytes > psize - (min_off as usize) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }

    let res = verify_slots_non_overlap(page, n_keys, Ghost(min_off), page_size, false);
    tri!(res);
    Ok((n_keys, min_off, total_bytes as u16))
}

/// Infallible internal-page compaction wrapper over `compact_slots_in_place`.
#[inline(always)]
fn compact_internal_raw(
    page: &mut [u8],
    page_size: u16,
    keep_n: u16,
    Ghost(min_off): Ghost<u16>,
    Ghost(expected_level): Ghost<u8>,
    Ghost(page_count): Ghost<u32>,
) -> (new_free_hi: u16)
    requires
        internal_header_valid(old(page)@, page_size, expected_level, page_count),
        1 <= keep_n as int <= le_u16(old(page)@, 2),
        INTERNAL_HEADER_LEN as int + keep_n as int * INTERNAL_SLOT_LEN as int <= min_off as int <= page_size as int,
        page_slots_in_bounds(old(page)@, keep_n as int, min_off as int, page_size as int, false),
        page_slots_non_overlapping(old(page)@, keep_n as int, false),
    ensures
        final(page).len() == old(page).len(),
        min_off as int <= new_free_hi as int <= page_size as int,
        new_free_hi as int == page_size as int - spec_sum_slot_totals(old(page)@, keep_n as int, false),
    no_unwind
{
    let ghost pre = page@;
    write_u16_le(page, 2, keep_n);
    proof {
        lemma_header_write_preserves_internal_slots(pre, page@, keep_n as int);
        lemma_sum_slot_totals_eq(pre, page@, keep_n as int, false);
    }
    compact_slots_in_place(page, keep_n, page_size, false, Ghost(min_off))
}

// ============================================================================
// Layer 3: inline-root mode Compact Inline Root Primitives
// ============================================================================

/// Inline slot `idx` byte offset in `bytes`.
pub open spec fn inline_slot_base(idx: int) -> int {
    INLINE_HEADER_LEN as int + idx * LEAF_SLOT_LEN as int
}

/// Decoded payload offset of inline slot `idx`.
pub open spec fn inline_slot_off(bytes: Seq<u8>, idx: int) -> int {
    le_u16(bytes, inline_slot_base(idx))
}

/// Decoded key length of inline slot `idx`.
pub open spec fn inline_slot_klen(bytes: Seq<u8>, idx: int) -> int {
    le_u16(bytes, inline_slot_base(idx) + 2)
}

/// Decoded value length of inline slot `idx`.
pub open spec fn inline_slot_vlen(bytes: Seq<u8>, idx: int) -> int {
    le_u16(bytes, inline_slot_base(idx) + 4)
}

/// Exact inline root layout predicate.
pub open spec fn inline_layout_valid(bytes: Seq<u8>) -> bool {
    &&& 4 <= bytes.len() <= u16::MAX as int
    &&& bytes[0] == 0
    &&& bytes[1] == 0
    &&& {
        let cnt = le_u16(bytes, 2);
        let dir_end = 4 + cnt * 6;
        &&& dir_end <= bytes.len()
        &&& forall|i: int| 0 <= i < cnt ==> {
            let off = #[trigger] inline_slot_off(bytes, i);
            let klen = inline_slot_klen(bytes, i);
            let vlen = inline_slot_vlen(bytes, i);
            dir_end <= off && off + klen + vlen <= bytes.len()
        }
    }
}

#[inline(always)]
fn read_inline_slot(bytes: &[u8], idx: usize) -> (res: (u16, u16, u16))
    requires 4 + (idx + 1) * 6 <= bytes.len(),
    ensures
        res.0 as int == inline_slot_off(bytes@, idx as int),
        res.1 as int == inline_slot_klen(bytes@, idx as int),
        res.2 as int == inline_slot_vlen(bytes@, idx as int),
    no_unwind
{
    let base = 4 + idx * 6;
    (read_contained_u16(bytes, base), read_contained_u16(bytes, base + 2), read_contained_u16(bytes, base + 4))
}

#[inline(always)]
fn write_inline_slot(bytes: &mut [u8], idx: usize, off: u16, klen: u16, vlen: u16)
    requires 4 + (idx + 1) * 6 <= old(bytes).len() <= u32::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        inline_slot_off(final(bytes)@, idx as int) == off as int,
        inline_slot_klen(final(bytes)@, idx as int) == klen as int,
        inline_slot_vlen(final(bytes)@, idx as int) == vlen as int,
        forall|p: int| 0 <= p < old(bytes).len()
            && !(4 + idx * 6 <= p < 4 + (idx + 1) * 6)
            ==> #[trigger] final(bytes)@[p] == old(bytes)@[p],
    no_unwind
{
    let base = 4 + idx * 6;
    write_u16_le(bytes, base, off);
    write_u16_le(bytes, base + 2, klen);
    write_u16_le(bytes, base + 4, vlen);
}

/// Initializes an empty inline root (`4` bytes: `[0, 0, 0, 0]`).
///
/// Returns `Ok(4)` on success, or `Err(ErrorKind::Capacity)` with zero bytes
/// written if `buf.len() < 4` (zero writes on error).
#[inline(always)]
pub fn init_empty(buf: &mut [u8]) -> (result: Result<u32>)
    ensures
        match result {
            Ok(used) => used == INLINE_HEADER_LEN && old(buf).len() >= 4
                && final(buf).len() == old(buf).len()
                && final(buf)@[0] == 0 && final(buf)@[1] == 0
                && final(buf)@[2] == 0 && final(buf)@[3] == 0
                && forall|p: int| 4 <= p < old(buf).len() ==> final(buf)@[p] == old(buf)@[p],
            Err(e) => e == Error::Fault { kind: ErrorKind::Capacity, offset: 0 }
                && final(buf)@ == old(buf)@,
        },
    no_unwind
{
    if buf.len() < INLINE_HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Capacity, 0));
    }
    buf[0] = 0;
    buf[1] = 0;
    buf[2] = 0;
    buf[3] = 0;
    Ok(INLINE_HEADER_LEN)
}

/// Validates a inline root (`height == 0`, contiguous canonical
/// payloads, strictly sorted keys, optional UTF-8 key check). Returns `Ok(count)`.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_inline_root(bytes: &[u8], check_utf8_keys: bool) -> (result: Result<u16>)
    ensures
        match result {
            Ok(cnt) => inline_layout_valid(bytes@) && cnt as int == le_u16(bytes@, 2),
            Err(_) => true,
        },
    no_unwind
{
    if bytes.len() < 4 {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    if bytes.len() > u16::MAX as usize {
        return Err(Error::new(ErrorKind::InvalidBoundary, 0));
    }
    if bytes[0] != 0 {
        return Err(Error::new(ErrorKind::InvalidTag, 0));
    }
    if bytes[1] != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }
    let cnt = read_contained_u16(bytes, 2);
    let n = cnt as usize;
    let dir_end = 4 + n * 6;
    if dir_end > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, 2));
    }

    let mut cursor: usize = dir_end;
    let mut prev_start: usize = 0;
    let mut prev_end: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == cnt as usize,
            4 <= bytes.len() <= u16::MAX as usize,
            bytes@[0] == 0 && bytes@[1] == 0,
            cnt as int == le_u16(bytes@, 2),
            dir_end == 4 + n * 6,
            dir_end <= cursor <= bytes.len(),
            prev_start <= prev_end <= bytes.len(),
            forall|j: int| 0 <= j < i ==> {
                let off = #[trigger] inline_slot_off(bytes@, j);
                let klen = inline_slot_klen(bytes@, j);
                let vlen = inline_slot_vlen(bytes@, j);
                dir_end <= off && off + klen + vlen <= bytes.len()
            },
        decreases n - i,
    {
        let (off, klen, vlen) = read_inline_slot(bytes, i);
        let slot_at = (4 + i * 6) as u32;
        if off as usize != cursor {
            return Err(Error::new(ErrorKind::InvalidBoundary, slot_at));
        }
        let total = (klen as usize) + (vlen as usize);
        if total > bytes.len() - cursor {
            return Err(Error::new(ErrorKind::Truncated, slot_at));
        }
        let ks = cursor;
        let ke = ks + (klen as usize);
        let kbytes = slice_range(bytes, ks, ke);
        if check_utf8_keys {
            tri!(check_utf8_slice(kbytes, ks as u32));
        }
        if i > 0 {
            let pbytes = slice_range(bytes, prev_start, prev_end);
            match compare_lex_bytes(pbytes, kbytes) {
                Ordering::Less => {}
                Ordering::Equal => return Err(Error::new(ErrorKind::DuplicateKey, ks as u32)),
                Ordering::Greater => return Err(Error::new(ErrorKind::UnsortedKeys, ks as u32)),
            }
        }
        prev_start = ks;
        prev_end = ke;
        cursor += total;
        i += 1;
    }

    if cursor != bytes.len() {
        return Err(Error::new(ErrorKind::InvalidBoundary, cursor as u32));
    }
    Ok(cnt)
}

/// Binary searches a validated inline root for `key`.
#[inline(always)]
fn inline_search(bytes: &[u8], cnt: u16, key: &[u8]) -> (res: (u16, bool))
    requires
        inline_layout_valid(bytes@),
        cnt as int == le_u16(bytes@, 2),
    ensures
        res.0 <= cnt,
        res.1 ==> res.0 < cnt,
    no_unwind
{
    let mut lo: usize = 0;
    let mut hi: usize = cnt as usize;
    while lo < hi
        invariant
            lo <= hi <= cnt as usize,
            inline_layout_valid(bytes@),
            cnt as int == le_u16(bytes@, 2),
            4 + (cnt as usize) * 6 <= bytes.len(),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        let (off, klen, _vlen) = read_inline_slot(bytes, mid);
        let ks = off as usize;
        let ke = ks + (klen as usize);
        match compare_lex_bytes(slice_range(bytes, ks, ke), key) {
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
            Ordering::Equal => return (mid as u16, true),
        }
    }
    (lo as u16, false)
}

/// Binary searches a validated leaf page for `key`.
#[inline(always)]
fn leaf_search(page: &[u8], Ghost(page_size): Ghost<u16>, n_entries: u16, key: &[u8]) -> (res: (u16, bool))
    requires
        leaf_header_valid(page@, page_size),
        n_entries as int == le_u16(page@, 2),
        page_slots_in_bounds(page@, n_entries as int, le_u16(page@, 6), page_size as int, true),
    ensures
        res.0 <= n_entries,
        res.1 ==> res.0 < n_entries,
    no_unwind
{
    let mut lo: usize = 0;
    let mut hi: usize = n_entries as usize;
    while lo < hi
        invariant
            lo <= hi <= n_entries as usize,
            leaf_header_valid(page@, page_size),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + (n_entries as usize) * LEAF_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n_entries as int, le_u16(page@, 6), page_size as int, true),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        let (off, klen, _) = read_leaf_slot(page, mid);
        let ks = off as usize;
        let ke = ks + (klen as usize);
        match compare_lex_bytes(slice_range(page, ks, ke), key) {
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
            Ordering::Equal => return (mid as u16, true),
        }
    }
    (lo as u16, false)
}

/// Binary searches a validated internal page for child slot index (`0..=n_keys`)
/// such that all keys `< idx` are `<= key` and key at `idx` (if any) is `> key`.
#[inline(always)]
fn internal_route(
    page: &[u8],
    Ghost(page_size): Ghost<u16>,
    n_keys: u16,
    key: &[u8],
    Ghost(expected_level): Ghost<u8>,
    Ghost(page_count): Ghost<u32>,
    Ghost(min_off): Ghost<u16>,
) -> (idx: usize)
    requires
        internal_header_valid(page@, page_size, expected_level, page_count),
        n_keys as int == le_u16(page@, 2),
        INTERNAL_HEADER_LEN as int + n_keys as int * INTERNAL_SLOT_LEN as int <= min_off as int <= page_size as int,
        page_slots_in_bounds(page@, n_keys as int, min_off as int, page_size as int, false),
    ensures idx <= n_keys as usize,
    no_unwind
{
    let mut lo: usize = 0;
    let mut hi: usize = n_keys as usize;
    while lo < hi
        invariant
            lo <= hi <= n_keys as usize,
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            INTERNAL_HEADER_LEN as usize + (n_keys as usize) * INTERNAL_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n_keys as int, min_off as int, page_size as int, false),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        let (koff, klen, _) = read_internal_slot(page, mid);
        let ks = koff as usize;
        let ke = ks + (klen as usize);
        match compare_lex_bytes(slice_range(page, ks, ke), key) {
            Ordering::Less | Ordering::Equal => lo = mid + 1,
            Ordering::Greater => hi = mid,
        }
    }
    lo
}

// ============================================================================
// Layer 4: O(1) Count, O(log n) path-checked Lookup, & O(n) Full-Tree Validation
// ============================================================================

/// Returns the entry count of a `PagedMap` / `PagedSet` in `O(1)` time.
///
/// Validates the inline-root header/length bounds (`bytes.len() <= u16::MAX`
/// and `4 + count * 6 <= bytes.len()`) or the full paged B+tree mode 16-byte paged header
/// (including `MIN_PAGE_SIZE <= page_size <= MAX_PAGE_SIZE`, `page_count >= 1`,
/// `root_page < page_count`, and `16 + page_count * page_size == bytes.len()`).
#[inline(always)]
pub fn count(bytes: &[u8]) -> (result: Result<u32>)
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if bytes.len() < INLINE_HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let height = bytes[0];
    let flags = bytes[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }
    if height == 0 {
        if bytes.len() > u16::MAX as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, 0));
        }
        let cnt = read_contained_u16(bytes, 2);
        if (INLINE_HEADER_LEN as usize) + (cnt as usize) * (LEAF_SLOT_LEN as usize) > bytes.len() {
            return Err(Error::new(ErrorKind::InvalidBoundary, 2));
        }
        return Ok(cnt as u32);
    }
    let (_, _, hdr_count, _, _) = tri!(parse_paged_header(bytes));
    Ok(hdr_count)
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn check_key_bounds(
    region: &[u8],
    key: &[u8],
    has_lo: bool,
    lo_start: usize,
    lo_end: usize,
    strict_lo: bool,
    has_hi: bool,
    hi_start: usize,
    hi_end: usize,
    err_off: u32,
) -> (result: Result<()>)
    requires
        has_lo ==> lo_start <= lo_end <= region.len(),
        has_hi ==> hi_start <= hi_end <= region.len(),
    no_unwind
{
    if has_lo {
        match compare_lex_bytes(key, slice_range(region, lo_start, lo_end)) {
            Ordering::Less => return Err(Error::new(ErrorKind::UnsortedKeys, err_off)),
            Ordering::Equal => {
                if strict_lo {
                    return Err(Error::new(ErrorKind::UnsortedKeys, err_off));
                }
            }
            Ordering::Greater => {}
        }
    }
    if has_hi {
        match compare_lex_bytes(key, slice_range(region, hi_start, hi_end)) {
            Ordering::Less => {}
            Ordering::Equal | Ordering::Greater => return Err(Error::new(ErrorKind::UnsortedKeys, err_off)),
        }
    }
    Ok(())
}

#[inline(always)]
fn parse_paged_header(bytes: &[u8]) -> (result: Result<(u8, u16, u32, u32, u32)>)
    ensures
        match result {
            Ok((height, page_size, _cnt, page_count, root_page)) => {
                &&& 1 <= height <= MAX_TREE_HEIGHT
                &&& MIN_PAGE_SIZE <= page_size <= MAX_PAGE_SIZE
                &&& page_count >= 1
                &&& root_page < page_count
                &&& bytes.len() <= u32::MAX as int
                &&& PAGED_HEADER_LEN as int + page_count as int * page_size as int == bytes.len()
            }
            Err(_) => true,
        },
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if bytes.len() < PAGED_HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let height = bytes[0];
    let flags = bytes[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }
    if height == 0 || height > MAX_TREE_HEIGHT {
        return Err(Error::new(ErrorKind::DepthExceeded, 0));
    }
    let page_size = read_contained_u16(bytes, 2);
    if !is_valid_page_size(page_size) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    let cnt = read_contained_word(bytes, 4);
    let page_count = read_contained_word(bytes, 8);
    let root_page = read_contained_word(bytes, 12);
    if page_count == 0 || root_page >= page_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, 8));
    }
    let pages_bytes = match page_count.checked_mul(page_size as u32) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 8)),
    };
    let expected_len = match PAGED_HEADER_LEN.checked_add(pages_bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 8)),
    };
    if bytes.len() != expected_len as usize {
        return Err(Error::new(ErrorKind::InvalidBoundary, 8));
    }
    Ok((height, page_size, cnt, page_count, root_page))
}

#[inline(always)]
fn page_offset(page_id: u32, page_size: u16, Ghost(page_count): Ghost<u32>, Ghost(total_len): Ghost<int>) -> (off: usize)
    requires
        page_id < page_count,
        page_size >= MIN_PAGE_SIZE,
        PAGED_HEADER_LEN as int + page_count as int * page_size as int <= total_len <= u32::MAX as int,
    ensures
        off == PAGED_HEADER_LEN as int + page_id as int * page_size as int,
        off + page_size as int <= total_len,
    no_unwind
{
    proof {
        assert((page_id as int) * (page_size as int) + (page_size as int) <= (page_count as int) * (page_size as int))
            by(nonlinear_arith)
            requires page_id < page_count, page_size >= MIN_PAGE_SIZE;
    }
    (PAGED_HEADER_LEN as usize) + (page_id as usize) * (page_size as usize)
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_internal_page_full(
    region: &[u8],
    page_base: usize,
    page_size: u16,
    expected_level: u8,
    page_count: u32,
    check_utf8_keys: bool,
    has_lo: bool,
    lo_start: usize,
    lo_end: usize,
    has_hi: bool,
    hi_start: usize,
    hi_end: usize,
) -> (result: Result<(u16, u16, u16)>)
    requires
        page_size >= MIN_PAGE_SIZE,
        expected_level >= 1,
        page_base + page_size as usize <= region.len() <= u32::MAX,
        has_lo ==> lo_start <= lo_end <= region.len(),
        has_hi ==> hi_start <= hi_end <= region.len(),
    ensures
        match result {
            Ok((n_keys, min_off, total_bytes)) => {
                let page = region@.subrange(page_base as int, page_base as int + page_size as int);
                let dir_end = INTERNAL_HEADER_LEN as int + n_keys as int * INTERNAL_SLOT_LEN as int;
                &&& internal_header_valid(page, page_size, expected_level, page_count)
                &&& n_keys as int == le_u16(page, 2)
                &&& dir_end <= min_off as int <= page_size as int
                &&& total_bytes as int == spec_sum_slot_totals(page, n_keys as int, false)
                &&& total_bytes as int <= page_size as int - min_off as int
                &&& page_slots_in_bounds(page, n_keys as int, min_off as int, page_size as int, false)
                &&& internal_children_in_bounds(page, n_keys as int, page_count)
                &&& page_slots_non_overlapping(page, n_keys as int, false)
            }
            Err(_) => true,
        },
    no_unwind
{
    let page = slice_range(region, page_base, page_base + page_size as usize);
    let (n_keys, min_off, total_bytes) = match verify_internal_layout(page, page_size, expected_level, page_count) {
        Ok(v) => v,
        Err(e) => return Err(e.rebase(page_base as u32)),
    };
    let n = n_keys as usize;
    let mut prev_start: usize = 0;
    let mut prev_end: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_keys as usize,
            page@ == region@.subrange(page_base as int, page_base as int + page_size as int),
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, min_off as int, page_size as int, false),
            prev_start <= prev_end <= page.len(),
            page_base + page_size as usize <= region.len() <= u32::MAX,
            has_lo ==> lo_start <= lo_end <= region.len(),
            has_hi ==> hi_start <= hi_end <= region.len(),
        decreases n - i,
    {
        let (koff, klen, _child) = read_internal_slot(page, i);
        let ks = koff as usize;
        let ke = ks + (klen as usize);
        let kbytes = slice_range(page, ks, ke);
        let abs_off = (page_base + ks) as u32;
        if check_utf8_keys {
            tri!(check_utf8_slice(kbytes, abs_off));
        }
        if i > 0 {
            match compare_lex_bytes(slice_range(page, prev_start, prev_end), kbytes) {
                Ordering::Less => {}
                Ordering::Equal => return Err(Error::new(ErrorKind::DuplicateKey, abs_off)),
                Ordering::Greater => return Err(Error::new(ErrorKind::UnsortedKeys, abs_off)),
            }
        }
        tri!(check_key_bounds(region, kbytes, has_lo, lo_start, lo_end, true, has_hi, hi_start, hi_end, abs_off));
        prev_start = ks;
        prev_end = ke;
        i += 1;
    }
    Ok((n_keys, min_off, total_bytes))
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn verify_leaf_page_in_tree(
    region: &[u8],
    page_base: usize,
    page_size: u16,
    page_count: u32,
    check_utf8_keys: bool,
    has_lo: bool,
    lo_start: usize,
    lo_end: usize,
    has_hi: bool,
    hi_start: usize,
    hi_end: usize,
) -> (result: Result<(u16, u16, u16, u32)>)
    requires
        page_size >= MIN_PAGE_SIZE,
        page_base + page_size as usize <= region.len() <= u32::MAX,
        has_lo ==> lo_start <= lo_end <= region.len(),
        has_hi ==> hi_start <= hi_end <= region.len(),
    ensures
        match result {
            Ok((n_entries, free_lo, total_bytes, next_leaf)) => {
                let page = region@.subrange(page_base as int, page_base as int + page_size as int);
                let free_hi = le_u16(page, 6);
                &&& leaf_header_valid(page, page_size)
                &&& n_entries as int == le_u16(page, 2)
                &&& free_lo as int == le_u16(page, 4)
                &&& next_leaf as int == le_word(page, 8)
                &&& (next_leaf == NO_PAGE || next_leaf < page_count)
                &&& total_bytes as int == spec_sum_slot_totals(page, n_entries as int, true)
                &&& total_bytes as int <= page_size as int - free_hi
                &&& page_slots_in_bounds(page, n_entries as int, free_hi, page_size as int, true)
                &&& page_slots_non_overlapping(page, n_entries as int, true)
            }
            Err(_) => true,
        },
    no_unwind
{
    let page = slice_range(region, page_base, page_base + page_size as usize);
    let (n_entries, free_lo, total_bytes) = match verify_leaf_layout(page, page_size) {
        Ok(v) => v,
        Err(e) => return Err(e.rebase(page_base as u32)),
    };
    let next_leaf = read_contained_word(page, 8);
    if next_leaf != NO_PAGE && next_leaf >= page_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, (page_base + 8) as u32));
    }
    let n = n_entries as usize;
    let mut prev_start: usize = 0;
    let mut prev_end: usize = 0;
    let mut i: usize = 0;
    while i < n
        invariant
            i <= n,
            n == n_entries as usize,
            page@ == region@.subrange(page_base as int, page_base as int + page_size as int),
            leaf_header_valid(page@, page_size),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, le_u16(page@, 6), page_size as int, true),
            prev_start <= prev_end <= page.len(),
            page_base + page_size as usize <= region.len() <= u32::MAX,
            has_lo ==> lo_start <= lo_end <= region.len(),
            has_hi ==> hi_start <= hi_end <= region.len(),
        decreases n - i,
    {
        let (off, klen, _vlen) = read_leaf_slot(page, i);
        let ks = off as usize;
        let ke = ks + (klen as usize);
        let kbytes = slice_range(page, ks, ke);
        let abs_off = (page_base + ks) as u32;
        if check_utf8_keys {
            tri!(check_utf8_slice(kbytes, abs_off));
        }
        if i > 0 {
            match compare_lex_bytes(slice_range(page, prev_start, prev_end), kbytes) {
                Ordering::Less => {}
                Ordering::Equal => return Err(Error::new(ErrorKind::DuplicateKey, abs_off)),
                Ordering::Greater => return Err(Error::new(ErrorKind::UnsortedKeys, abs_off)),
            }
        }
        tri!(check_key_bounds(region, kbytes, has_lo, lo_start, lo_end, false, has_hi, hi_start, hi_end, abs_off));
        prev_start = ks;
        prev_end = ke;
        i += 1;
    }
    Ok((n_entries, free_lo, total_bytes, next_leaf))
}

/// Honest `O(log n)` path-checked lookup for inline roots and paged B+tree
/// level-stratified paged B+Trees.
///
/// Validates either the complete inline root OR the 16-byte paged B+tree mode header
/// plus every internal and leaf page along the root-to-leaf descent (strict
/// level decrement `height -> ... -> 0`, child bounds `< page_count`, separator
/// interval bounds `lo <= keys < hi`, sorted keys, optional UTF-8 keys, and
/// non-overlapping payloads).
///
/// Returns `Ok(Some(val_span))` (relative to `bytes[0]`) when found, or
/// `Ok(None)` when absent.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn path_checked_get(
    bytes: &[u8],
    key: &[u8],
    expected_page_size: u16,
    check_utf8_keys: bool,
) -> (result: Result<Option<Span>>)
    ensures
        match result {
            Ok(Some(span)) => span.start <= span.end && span.end <= bytes.len(),
            _ => true,
        },
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if !is_valid_page_size(expected_page_size) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    if bytes.len() < INLINE_HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let height = bytes[0];
    let flags = bytes[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }

    if height == 0 {
        if bytes.len() > expected_page_size as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, 0));
        }
        let cnt = tri!(verify_inline_root(bytes, check_utf8_keys));
        let (idx, found) = inline_search(bytes, cnt, key);
        if !found {
            return Ok(None);
        }
        let (off, klen, vlen) = read_inline_slot(bytes, idx as usize);
        let vstart = (off as u32) + (klen as u32);
        let vend = vstart + (vlen as u32);
        return Ok(Some(Span { start: vstart, end: vend }));
    }

    let (height, page_size, _cnt, page_count, root_page) = tri!(parse_paged_header(bytes));
    if page_size != expected_page_size {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    let mut cur_page: u32 = root_page;
    let mut expected_level: u8 = height;
    let mut has_lo: bool = false;
    let mut lo_start: usize = 0;
    let mut lo_end: usize = 0;
    let mut has_hi: bool = false;
    let mut hi_start: usize = 0;
    let mut hi_end: usize = 0;

    while expected_level > 0
        invariant
            0 <= expected_level <= height <= MAX_TREE_HEIGHT,
            page_size >= MIN_PAGE_SIZE,
            page_count >= 1,
            cur_page < page_count,
            bytes.len() <= u32::MAX,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == bytes.len(),
            has_lo ==> lo_start <= lo_end <= bytes.len(),
            has_hi ==> hi_start <= hi_end <= bytes.len(),
        decreases expected_level,
    {
        let pbase = page_offset(cur_page, page_size, Ghost(page_count), Ghost(bytes.len() as int));
        let (n_keys, _min_off, _total_bytes) = tri!(verify_internal_page_full(
            bytes, pbase, page_size, expected_level, page_count, check_utf8_keys,
            has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
        ));
        let ghost min_off = _min_off;
        let page = slice_range(bytes, pbase, pbase + page_size as usize);
        let lo = internal_route(
            page, Ghost(page_size), n_keys, key,
            Ghost(expected_level), Ghost(page_count), Ghost(min_off),
        );

        if lo == 0 {
            let (koff, klen, _) = read_internal_slot(page, 0);
            has_hi = true;
            hi_start = pbase + koff as usize;
            hi_end = hi_start + klen as usize;
            cur_page = read_contained_word(page, 4);
        } else {
            let (lkoff, lklen, rchild) = read_internal_slot(page, lo - 1);
            has_lo = true;
            lo_start = pbase + lkoff as usize;
            lo_end = lo_start + lklen as usize;
            if lo < n_keys as usize {
                let (rkoff, rklen, _) = read_internal_slot(page, lo);
                has_hi = true;
                hi_start = pbase + rkoff as usize;
                hi_end = hi_start + rklen as usize;
            }
            cur_page = rchild;
        }
        expected_level -= 1;
    }

    let pbase = page_offset(cur_page, page_size, Ghost(page_count), Ghost(bytes.len() as int));
    let (n_entries, _, _, _) = tri!(verify_leaf_page_in_tree(
        bytes, pbase, page_size, page_count, check_utf8_keys,
        has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
    ));
    let page = slice_range(bytes, pbase, pbase + page_size as usize);
    let (idx, found) = leaf_search(page, Ghost(page_size), n_entries, key);
    if !found {
        return Ok(None);
    }
    let (off, klen, vlen) = read_leaf_slot(page, idx as usize);
    let vstart = (pbase + (off as usize) + (klen as usize)) as u32;
    let vend = vstart + (vlen as u32);
    Ok(Some(Span { start: vstart, end: vend }))
}

/// Frame invariant for `validate_full_tree` iterative DFS stack slot `d`.
pub open spec fn dfs_frame_valid(
    bytes: Seq<u8>,
    pid: u32,
    nk: u16,
    child_idx: u16,
    has_lo: bool,
    lo_s: u32,
    lo_e: u32,
    has_hi: bool,
    hi_s: u32,
    hi_e: u32,
    page_size: u16,
    level: u8,
    page_count: u32,
) -> bool {
    let pb = PAGED_HEADER_LEN as int + pid as int * page_size as int;
    let pg = bytes.subrange(pb, pb + page_size as int);
    &&& pid < page_count
    &&& level >= 1
    &&& internal_header_valid(pg, page_size, level, page_count)
    &&& nk as int == le_u16(pg, 2)
    &&& child_idx <= nk + 1
    &&& page_slots_in_bounds(pg, nk as int, INTERNAL_HEADER_LEN as int + nk as int * INTERNAL_SLOT_LEN as int, page_size as int, false)
    &&& internal_children_in_bounds(pg, nk as int, page_count)
    &&& (has_lo ==> lo_s <= lo_e <= bytes.len())
    &&& (has_hi ==> hi_s <= hi_e <= bytes.len())
}

/// Validates the entire `PagedMap` / `PagedSet` in `O(n)` time and `O(1)` stack
/// space, proving every page `0..page_count` is reachable, acyclic, unshared,
/// within separator bounds, properly leaf-linked, and matches the header `count`.
///
/// Returns `Ok(count)` on success.
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn validate_full_tree(
    bytes: &[u8],
    expected_page_size: u16,
    check_utf8_keys: bool,
) -> (result: Result<u32>)
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if !is_valid_page_size(expected_page_size) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    if bytes.len() < INLINE_HEADER_LEN as usize {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }
    let height = bytes[0];
    let flags = bytes[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }
    if height == 0 {
        if bytes.len() > expected_page_size as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, 0));
        }
        let cnt = tri!(verify_inline_root(bytes, check_utf8_keys));
        return Ok(cnt as u32);
    }

    let (height, page_size, hdr_count, page_count, root_page) = tri!(parse_paged_header(bytes));
    if page_size != expected_page_size {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    let h = height as usize;
    let root_base = page_offset(root_page, page_size, Ghost(page_count), Ghost(bytes.len() as int));
    let (root_n_keys, _, _) = tri!(verify_internal_page_full(
        bytes, root_base, page_size, height, page_count, check_utf8_keys,
        false, 0, 0, false, 0, 0,
    ));

    let mut frame_page: [u32; 4] = [0, 0, 0, 0];
    let mut frame_n_keys: [u16; 4] = [0, 0, 0, 0];
    let mut frame_child: [u16; 4] = [0, 0, 0, 0];
    let mut frame_has_lo: [bool; 4] = [false, false, false, false];
    let mut frame_lo_start: [u32; 4] = [0, 0, 0, 0];
    let mut frame_lo_end: [u32; 4] = [0, 0, 0, 0];
    let mut frame_has_hi: [bool; 4] = [false, false, false, false];
    let mut frame_hi_start: [u32; 4] = [0, 0, 0, 0];
    let mut frame_hi_end: [u32; 4] = [0, 0, 0, 0];

    frame_page[0] = root_page;
    frame_n_keys[0] = root_n_keys;
    frame_child[0] = 0;

    let mut depth: usize = 0;
    let mut visited_pages: u32 = 1;
    let mut total_entries: u64 = 0;
    let mut seen_leaf: bool = false;
    let mut expected_next_leaf: u32 = NO_PAGE;
    let mut step_budget: u64 = (page_count as u64) * 2 + 2;

    loop
        invariant
            1 <= h <= MAX_TREE_HEIGHT as usize,
            h == height as usize,
            depth < h,
            page_size >= MIN_PAGE_SIZE,
            page_count >= 1,
            bytes.len() <= u32::MAX,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == bytes.len(),
            visited_pages <= page_count,
            total_entries <= (visited_pages as u64) * (u16::MAX as u64),
            forall|d: int| 0 <= d <= depth ==> #[trigger] dfs_frame_valid(
                bytes@,
                frame_page[d],
                frame_n_keys[d],
                frame_child[d],
                frame_has_lo[d],
                frame_lo_start[d],
                frame_lo_end[d],
                frame_has_hi[d],
                frame_hi_start[d],
                frame_hi_end[d],
                page_size,
                (height as int - d) as u8,
                page_count,
            ),
        decreases step_budget,
    {
        if step_budget == 0 {
            return Err(Error::new(ErrorKind::InvalidBoundary, 8));
        }
        step_budget -= 1;

        proof {
            assert(dfs_frame_valid(
                bytes@, frame_page[depth as int], frame_n_keys[depth as int], frame_child[depth as int],
                frame_has_lo[depth as int], frame_lo_start[depth as int], frame_lo_end[depth as int],
                frame_has_hi[depth as int], frame_hi_start[depth as int], frame_hi_end[depth as int],
                page_size, (height as int - depth as int) as u8, page_count,
            ));
        }
        let cur_n_keys = frame_n_keys[depth];
        let child_idx = frame_child[depth];
        if child_idx > cur_n_keys {
            if depth == 0 {
                break;
            }
            depth -= 1;
            continue;
        }

        frame_child[depth] = child_idx + 1;
        let cur_pid = frame_page[depth];
        let pbase = page_offset(cur_pid, page_size, Ghost(page_count), Ghost(bytes.len() as int));
        let page = slice_range(bytes, pbase, pbase + page_size as usize);
        proof {
            assert(INTERNAL_HEADER_LEN as usize + (cur_n_keys as usize) * INTERNAL_SLOT_LEN as usize <= page.len());
        }

        let mut c_has_lo = frame_has_lo[depth];
        let mut c_lo_s = frame_lo_start[depth] as usize;
        let mut c_lo_e = frame_lo_end[depth] as usize;
        let mut c_has_hi = frame_has_hi[depth];
        let mut c_hi_s = frame_hi_start[depth] as usize;
        let mut c_hi_e = frame_hi_end[depth] as usize;

        let child_pid: u32 = if child_idx == 0 {
            let (koff, klen, _) = read_internal_slot(page, 0);
            c_has_hi = true;
            c_hi_s = pbase + koff as usize;
            c_hi_e = c_hi_s + klen as usize;
            read_contained_word(page, 4)
        } else {
            let (lkoff, lklen, rchild) = read_internal_slot(page, (child_idx - 1) as usize);
            c_has_lo = true;
            c_lo_s = pbase + lkoff as usize;
            c_lo_e = c_lo_s + lklen as usize;
            if child_idx < cur_n_keys {
                let (rkoff, rklen, _) = read_internal_slot(page, child_idx as usize);
                c_has_hi = true;
                c_hi_s = pbase + rkoff as usize;
                c_hi_e = c_hi_s + rklen as usize;
            }
            rchild
        };

        if visited_pages >= page_count {
            return Err(Error::new(ErrorKind::InvalidBoundary, 8));
        }
        visited_pages += 1;

        let child_base = page_offset(child_pid, page_size, Ghost(page_count), Ghost(bytes.len() as int));
        if depth + 1 == h {
            let (leaf_n, _, _, next_leaf) = tri!(verify_leaf_page_in_tree(
                bytes, child_base, page_size, page_count, check_utf8_keys,
                c_has_lo, c_lo_s, c_lo_e, c_has_hi, c_hi_s, c_hi_e,
            ));
            if !seen_leaf {
                seen_leaf = true;
            } else if expected_next_leaf != child_pid {
                return Err(Error::new(ErrorKind::InvalidBoundary, (child_base + 8) as u32));
            }
            expected_next_leaf = next_leaf;
            total_entries += leaf_n as u64;
        } else {
            let child_level = height - (depth as u8) - 1;
            let (child_nk, _, _) = tri!(verify_internal_page_full(
                bytes, child_base, page_size, child_level, page_count, check_utf8_keys,
                c_has_lo, c_lo_s, c_lo_e, c_has_hi, c_hi_s, c_hi_e,
            ));
            depth += 1;
            frame_page[depth] = child_pid;
            frame_n_keys[depth] = child_nk;
            frame_child[depth] = 0;
            frame_has_lo[depth] = c_has_lo;
            frame_lo_start[depth] = c_lo_s as u32;
            frame_lo_end[depth] = c_lo_e as u32;
            frame_has_hi[depth] = c_has_hi;
            frame_hi_start[depth] = c_hi_s as u32;
            frame_hi_end[depth] = c_hi_e as u32;
        }
    }

    if !seen_leaf || expected_next_leaf != NO_PAGE {
        return Err(Error::new(ErrorKind::InvalidBoundary, 8));
    }
    if visited_pages != page_count {
        return Err(Error::new(ErrorKind::InvalidBoundary, 8));
    }
    if total_entries != hdr_count as u64 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }
    Ok(hdr_count)
}

// ============================================================================
// Layer 5: Mutation Helpers (inline-root mode, Promotion, paged B+tree mode Upsert/Split & Remove)
// ============================================================================

#[derive(Clone, Copy)]
struct KeyRef {
    is_input: bool,
    start: u32,
    len: u16,
}

impl KeyRef {
    #[inline(always)]
    fn input(len: u16) -> (k: Self)
        ensures k.is_input && k.len == len,
        no_unwind
    {
        KeyRef { is_input: true, start: 0, len }
    }

    #[inline(always)]
    fn in_buf(start: u32, len: u16) -> (k: Self)
        ensures !k.is_input && k.start == start && k.len == len,
        no_unwind
    {
        KeyRef { is_input: false, start, len }
    }
}

#[inline(always)]
fn copy_key_ref(buf: &mut [u8], dst_off: usize, kref: KeyRef, input_key: &[u8])
    requires
        old(buf).len() <= u32::MAX,
        dst_off + kref.len as usize <= old(buf).len(),
        kref.is_input ==> kref.len as usize == input_key.len(),
        !kref.is_input ==> (kref.start as usize) + (kref.len as usize) <= old(buf).len(),
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(dst_off <= p < dst_off + kref.len as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    if kref.is_input {
        copy_into(buf, dst_off, input_key);
    } else {
        let s = kref.start as usize;
        let l = kref.len as usize;
        move_within_checked(buf, s, s + l, dst_off);
    }
}

#[inline(always)]
fn cmp_slice_key_ref(buf: &[u8], a_start: usize, a_end: usize, kref: KeyRef, input_key: &[u8]) -> (ord: Ordering)
    requires
        a_start <= a_end <= buf.len(),
        kref.is_input ==> kref.len as usize == input_key.len(),
        !kref.is_input ==> (kref.start as usize) + (kref.len as usize) <= buf.len(),
    no_unwind
{
    let a = slice_range(buf, a_start, a_end);
    if kref.is_input {
        compare_lex_bytes(a, input_key)
    } else {
        let ks = kref.start as usize;
        let ke = ks + (kref.len as usize);
        compare_lex_bytes(a, slice_range(buf, ks, ke))
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn internal_find_insert_pos(
    buf: &[u8],
    page_base: usize,
    page_size: u16,
    n_keys: u16,
    kref: KeyRef,
    input_key: &[u8],
    Ghost(expected_level): Ghost<u8>,
    Ghost(page_count): Ghost<u32>,
    Ghost(min_off): Ghost<u16>,
) -> (result: Result<u16>)
    requires
        page_size >= MIN_PAGE_SIZE,
        expected_level >= 1,
        page_base + page_size as usize <= buf.len(),
        internal_header_valid(buf@.subrange(page_base as int, page_base as int + page_size as int), page_size, expected_level, page_count),
        n_keys as int == le_u16(buf@.subrange(page_base as int, page_base as int + page_size as int), 2),
        INTERNAL_HEADER_LEN as int + n_keys as int * INTERNAL_SLOT_LEN as int <= min_off as int <= page_size as int,
        page_slots_in_bounds(
            buf@.subrange(page_base as int, page_base as int + page_size as int),
            n_keys as int,
            min_off as int,
            page_size as int,
            false,
        ),
        kref.is_input ==> kref.len as usize == input_key.len(),
        !kref.is_input ==> (kref.start as usize) + (kref.len as usize) <= buf.len(),
    ensures
        match result {
            Ok(pos) => pos <= n_keys,
            Err(_) => true,
        },
    no_unwind
{
    let page = slice_range(buf, page_base, page_base + page_size as usize);
    let mut lo: usize = 0;
    let mut hi: usize = n_keys as usize;
    while lo < hi
        invariant
            lo <= hi <= n_keys as usize,
            page@ == buf@.subrange(page_base as int, page_base as int + page_size as int),
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            INTERNAL_HEADER_LEN as usize + (n_keys as usize) * INTERNAL_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n_keys as int, min_off as int, page_size as int, false),
            page_base + page_size as usize <= buf.len(),
            kref.is_input ==> kref.len as usize == input_key.len(),
            !kref.is_input ==> (kref.start as usize) + (kref.len as usize) <= buf.len(),
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        let (koff, klen, _) = read_internal_slot(page, mid);
        let ks = page_base + koff as usize;
        let ke = ks + klen as usize;
        match cmp_slice_key_ref(buf, ks, ke, kref, input_key) {
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
            Ordering::Equal => return Err(Error::new(ErrorKind::DuplicateKey, ks as u32)),
        }
    }
    Ok(lo as u16)
}

/// Virtual entry payload length at index `v` in a leaf undergoing upsert at `slot_idx`.
spec fn spec_vleaf_len(page: Seq<u8>, slot_idx: int, found: bool, new_len: int, v: int) -> int {
    if v == slot_idx { new_len }
    else if found || v < slot_idx { page_slot_total(page, v, true) }
    else { page_slot_total(page, v - 1, true) }
}

/// Prefix sum of `spec_vleaf_len` over `0..k`.
spec fn spec_vleaf_sum(page: Seq<u8>, slot_idx: int, found: bool, new_len: int, k: int) -> int
    decreases k,
{
    if k <= 0 { 0 }
    else { spec_vleaf_sum(page, slot_idx, found, new_len, k - 1) + spec_vleaf_len(page, slot_idx, found, new_len, k - 1) }
}

#[cfg(verus_only)]
proof fn lemma_vleaf_sum_mono(
    page: Seq<u8>,
    n: int,
    slot_idx: int,
    found: bool,
    new_len: int,
    a: int,
    b: int,
)
    requires
        0 <= a <= b <= (if found { n } else { n + 1 }),
        0 <= new_len,
        page_dir_end(n, true) <= page.len(),
        found ==> 0 <= slot_idx < n,
        !found ==> 0 <= slot_idx <= n,
    ensures
        spec_vleaf_sum(page, slot_idx, found, new_len, a) <= spec_vleaf_sum(page, slot_idx, found, new_len, b),
    decreases b - a,
{
    if a < b {
        lemma_vleaf_sum_mono(page, n, slot_idx, found, new_len, a, b - 1);
        let v = b - 1;
        if v != slot_idx {
            let orig = if found || v < slot_idx { v } else { v - 1 };
            lemma_page_slot_total_nonneg(page, orig, true);
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_vleaf_left_eq_slot_sum(
    page: Seq<u8>,
    slot_idx: int,
    found: bool,
    new_len: int,
    mid: int,
)
    requires
        0 <= slot_idx,
        0 <= mid,
    ensures
        if found && slot_idx < mid {
            spec_vleaf_sum(page, slot_idx, found, new_len, mid)
                == spec_sum_slot_totals(page, mid, true) - page_slot_total(page, slot_idx, true) + new_len
        } else if !found && slot_idx < mid {
            spec_vleaf_sum(page, slot_idx, found, new_len, mid)
                == spec_sum_slot_totals(page, mid - 1, true) + new_len
        } else {
            spec_vleaf_sum(page, slot_idx, found, new_len, mid)
                == spec_sum_slot_totals(page, mid, true)
        },
    decreases mid,
{
    if mid > 0 {
        lemma_vleaf_left_eq_slot_sum(page, slot_idx, found, new_len, mid - 1);
    }
}

/// Virtual separator key length at index `v` in an internal page undergoing insert at `ins_idx`.
spec fn spec_vint_len(page: Seq<u8>, ins_idx: int, new_len: int, v: int) -> int {
    if v == ins_idx { new_len }
    else if v < ins_idx { page_slot_total(page, v, false) }
    else { page_slot_total(page, v - 1, false) }
}

/// Prefix sum of `spec_vint_len` over `0..k`.
spec fn spec_vint_sum(page: Seq<u8>, ins_idx: int, new_len: int, k: int) -> int
    decreases k,
{
    if k <= 0 { 0 }
    else { spec_vint_sum(page, ins_idx, new_len, k - 1) + spec_vint_len(page, ins_idx, new_len, k - 1) }
}

#[cfg(verus_only)]
proof fn lemma_vint_sum_mono(
    page: Seq<u8>,
    n: int,
    ins_idx: int,
    new_len: int,
    a: int,
    b: int,
)
    requires
        0 <= a <= b <= n + 1,
        0 <= new_len,
        0 <= ins_idx <= n,
        page_dir_end(n, false) <= page.len(),
    ensures
        spec_vint_sum(page, ins_idx, new_len, a) <= spec_vint_sum(page, ins_idx, new_len, b),
    decreases b - a,
{
    if a < b {
        lemma_vint_sum_mono(page, n, ins_idx, new_len, a, b - 1);
        let v = b - 1;
        if v != ins_idx {
            let orig = if v < ins_idx { v } else { v - 1 };
            lemma_page_slot_total_nonneg(page, orig, false);
        }
    }
}

#[cfg(verus_only)]
proof fn lemma_vint_left_eq_slot_sum(
    page: Seq<u8>,
    ins_idx: int,
    new_len: int,
    piv: int,
)
    requires
        0 <= ins_idx,
        0 <= piv,
    ensures
        if ins_idx < piv {
            spec_vint_sum(page, ins_idx, new_len, piv)
                == spec_sum_slot_totals(page, piv - 1, false) + new_len
        } else {
            spec_vint_sum(page, ins_idx, new_len, piv)
                == spec_sum_slot_totals(page, piv, false)
        },
    decreases piv,
{
    if piv > 0 {
        lemma_vint_left_eq_slot_sum(page, ins_idx, new_len, piv - 1);
    }
}

/// Virtual entry payload length at index `v` in an inline root undergoing promotion/upsert.
spec fn spec_vinline_len(bytes: Seq<u8>, idx: int, found: bool, new_len: int, v: int) -> int {
    if v == idx { new_len }
    else if found || v < idx { inline_slot_klen(bytes, v) + inline_slot_vlen(bytes, v) }
    else { inline_slot_klen(bytes, v - 1) + inline_slot_vlen(bytes, v - 1) }
}

/// Prefix sum of `spec_vinline_len` over `0..k`.
spec fn spec_vinline_sum(bytes: Seq<u8>, idx: int, found: bool, new_len: int, k: int) -> int
    decreases k,
{
    if k <= 0 { 0 }
    else { spec_vinline_sum(bytes, idx, found, new_len, k - 1) + spec_vinline_len(bytes, idx, found, new_len, k - 1) }
}

#[cfg(verus_only)]
proof fn lemma_vinline_sum_mono(
    bytes: Seq<u8>,
    n: int,
    idx: int,
    found: bool,
    new_len: int,
    a: int,
    b: int,
)
    requires
        0 <= a <= b <= (if found { n } else { n + 1 }),
        0 <= new_len,
        4 + n * 6 <= bytes.len(),
        found ==> 0 <= idx < n,
        !found ==> 0 <= idx <= n,
    ensures
        spec_vinline_sum(bytes, idx, found, new_len, a) <= spec_vinline_sum(bytes, idx, found, new_len, b),
    decreases b - a,
{
    if a < b {
        lemma_vinline_sum_mono(bytes, n, idx, found, new_len, a, b - 1);
    }
}

#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn leaf_find_split(
    page: &[u8],
    page_size: u16,
    n_entries: u16,
    slot_idx: u16,
    found: bool,
    new_entry_len: u16,
) -> (result: Option<u16>)
    requires
        leaf_header_valid(page@, page_size),
        n_entries as int == le_u16(page@, 2),
        page_slots_in_bounds(page@, n_entries as int, le_u16(page@, 6), page_size as int, true),
        found ==> slot_idx < n_entries,
        !found ==> slot_idx <= n_entries,
        (new_entry_len as int) + LEAF_SLOT_LEN as int <= page_size as int - LEAF_HEADER_LEN as int,
    ensures
        match result {
            Some(mid) => {
                let m = n_entries as int + (if found { 0int } else { 1int });
                let total = spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, m);
                let left_p = spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, mid as int);
                &&& 1 <= mid as int && (mid as int) < m
                &&& LEAF_HEADER_LEN as int + (mid as int) * (LEAF_SLOT_LEN as int) + left_p <= page_size as int
                &&& LEAF_HEADER_LEN as int + (m - mid as int) * (LEAF_SLOT_LEN as int) + (total - left_p) <= page_size as int
            }
            None => true,
        },
    no_unwind
{
    let n = n_entries as usize;
    let m = if found { n } else { n + 1 };
    if m < 2 {
        return None;
    }
    let cap = (page_size - LEAF_HEADER_LEN) as u64;

    let mut total_pay: u64 = 0;
    let mut i: usize = 0;
    while i < m
        invariant
            i <= m,
            m == (if found { n as int } else { n + 1 }),
            n == n_entries as usize,
            leaf_header_valid(page@, page_size),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, le_u16(page@, 6), page_size as int, true),
            found ==> slot_idx < n_entries,
            !found ==> slot_idx <= n_entries,
            (new_entry_len as int) + LEAF_SLOT_LEN as int <= page_size as int - LEAF_HEADER_LEN as int,
            total_pay as int == spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, i as int),
            total_pay <= (i as u64) * (page_size as u64),
        decreases m - i,
    {
        let elen: u64 = if i == slot_idx as usize {
            new_entry_len as u64
        } else if found || i < slot_idx as usize {
            let (_off, kl, vl) = read_leaf_slot(page, i);
            proof {
                assert(page_slot_off(page@, i as int, true) >= 0);
                assert(page_slot_total(page@, i as int, true) <= page_size as int);
            }
            (kl as u64) + (vl as u64)
        } else {
            let (_off, kl, vl) = read_leaf_slot(page, i - 1);
            proof {
                assert(page_slot_off(page@, i as int - 1, true) >= 0);
                assert(page_slot_total(page@, i as int - 1, true) <= page_size as int);
            }
            (kl as u64) + (vl as u64)
        };
        proof {
            assert(m <= page_size as usize && page_size <= u16::MAX);
            assert(elen <= page_size as u64);
            assert((i as u64) * (page_size as u64) + (page_size as u64) == ((i + 1) as u64) * (page_size as u64)
                && ((i + 1) as u64) * (page_size as u64) <= 65536u64 * 65535u64)
                by(nonlinear_arith)
                requires i < m, m <= 65536, page_size <= 65535;
        }
        total_pay += elen;
        i += 1;
    }

    proof {
        assert((m as u64) * (page_size as u64) <= 65536u64 * 65535u64
            && (m as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64)
            by(nonlinear_arith)
            requires m <= 65536, page_size <= 65535;
    }
    let total_mass = total_pay + (m as u64) * (LEAF_SLOT_LEN as u64);
    let half_mass = total_mass / 2;
    let mut best_found: bool = false;
    let mut best_mid: usize = 1;
    let mut best_diff: u64 = u64::MAX;

    let mut acc_pay: u64 = 0;
    let mut k: usize = 0;
    while k < m - 1
        invariant
            k <= m - 1,
            m >= 2,
            m == (if found { n as int } else { n + 1 }),
            n == n_entries as usize,
            leaf_header_valid(page@, page_size),
            n_entries as int == le_u16(page@, 2),
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, le_u16(page@, 6), page_size as int, true),
            found ==> slot_idx < n_entries,
            !found ==> slot_idx <= n_entries,
            cap == (page_size - LEAF_HEADER_LEN) as u64,
            acc_pay as int == spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, k as int),
            total_pay as int == spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, m as int),
            acc_pay <= total_pay,
            total_pay <= (m as u64) * (page_size as u64),
            best_found ==> {
                let lp = spec_vleaf_sum(page@, slot_idx as int, found, new_entry_len as int, best_mid as int);
                &&& 1 <= best_mid && best_mid < m
                &&& LEAF_HEADER_LEN as int + best_mid * (LEAF_SLOT_LEN as int) + lp <= page_size as int
                &&& LEAF_HEADER_LEN as int + (m - best_mid) * (LEAF_SLOT_LEN as int) + (total_pay as int - lp) <= page_size as int
            },
        decreases (m - 1) - k,
    {
        let elen: u64 = if k == slot_idx as usize {
            new_entry_len as u64
        } else if found || k < slot_idx as usize {
            let (_, kl, vl) = read_leaf_slot(page, k);
            (kl as u64) + (vl as u64)
        } else {
            let (_, kl, vl) = read_leaf_slot(page, k - 1);
            (kl as u64) + (vl as u64)
        };
        proof {
            lemma_vleaf_sum_mono(page@, n as int, slot_idx as int, found, new_entry_len as int, k as int + 1, m as int);
        }
        acc_pay += elen;
        let mid = k + 1;
        proof {
            assert((m as u64) * (page_size as u64) <= 65536u64 * 65535u64
                && (mid as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64
                && ((m - mid) as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64)
                by(nonlinear_arith)
                requires 1 <= mid < m, m <= 65536, page_size <= 65535;
        }
        let left_mass = (mid as u64) * (LEAF_SLOT_LEN as u64) + acc_pay;
        let right_mass = ((m - mid) as u64) * (LEAF_SLOT_LEN as u64) + (total_pay - acc_pay);
        if left_mass <= cap && right_mass <= cap {
            #[allow(clippy::manual_abs_diff)]
            let diff = if left_mass >= half_mass { left_mass - half_mass } else { half_mass - left_mass };
            if !best_found || diff < best_diff {
                best_found = true;
                best_mid = mid;
                best_diff = diff;
            }
        }
        k += 1;
    }

    if best_found { Some(best_mid as u16) } else { None }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn internal_find_split(
    page: &[u8],
    page_size: u16,
    n_keys: u16,
    ins_idx: u16,
    new_sep_len: u16,
    Ghost(expected_level): Ghost<u8>,
    Ghost(page_count): Ghost<u32>,
    Ghost(min_off): Ghost<u16>,
) -> (result: Option<u16>)
    requires
        internal_header_valid(page@, page_size, expected_level, page_count),
        n_keys as int == le_u16(page@, 2),
        INTERNAL_HEADER_LEN as int + n_keys as int * INTERNAL_SLOT_LEN as int <= min_off as int <= page_size as int,
        page_slots_in_bounds(page@, n_keys as int, min_off as int, page_size as int, false),
        ins_idx <= n_keys,
        new_sep_len <= page_size,
    ensures
        match result {
            Some(piv) => {
                let m = n_keys as int + 1;
                let total = spec_vint_sum(page@, ins_idx as int, new_sep_len as int, m);
                let left_b = spec_vint_sum(page@, ins_idx as int, new_sep_len as int, piv as int);
                let after_piv = spec_vint_sum(page@, ins_idx as int, new_sep_len as int, piv as int + 1);
                &&& 1 <= piv as int && (piv as int) <= (n_keys as int) - 1
                &&& INTERNAL_HEADER_LEN as int + (piv as int) * (INTERNAL_SLOT_LEN as int) + left_b <= page_size as int
                &&& INTERNAL_HEADER_LEN as int + (n_keys as int - piv as int) * (INTERNAL_SLOT_LEN as int) + (total - after_piv) <= page_size as int
            }
            None => true,
        },
    no_unwind
{
    let n = n_keys as usize;
    let m = n + 1;
    if m < 3 {
        return None;
    }
    let cap = (page_size - INTERNAL_HEADER_LEN) as u64;

    let mut total_kbytes: u64 = 0;
    let mut i: usize = 0;
    while i < m
        invariant
            i <= m,
            m == n + 1,
            n == n_keys as usize,
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, min_off as int, page_size as int, false),
            ins_idx <= n_keys,
            new_sep_len <= page_size,
            total_kbytes as int == spec_vint_sum(page@, ins_idx as int, new_sep_len as int, i as int),
            total_kbytes <= (i as u64) * (page_size as u64),
        decreases m - i,
    {
        let kl: u64 = if i == ins_idx as usize {
            new_sep_len as u64
        } else if i < ins_idx as usize {
            let (_off, klen, _) = read_internal_slot(page, i);
            proof {
                assert(page_slot_off(page@, i as int, false) >= 0);
                assert(page_slot_total(page@, i as int, false) <= page_size as int);
            }
            klen as u64
        } else {
            let (_off, klen, _) = read_internal_slot(page, i - 1);
            proof {
                assert(page_slot_off(page@, i as int - 1, false) >= 0);
                assert(page_slot_total(page@, i as int - 1, false) <= page_size as int);
            }
            klen as u64
        };
        proof {
            assert(m <= page_size as usize && page_size <= u16::MAX);
            assert(kl <= page_size as u64);
            assert((i as u64) * (page_size as u64) + (page_size as u64) == ((i + 1) as u64) * (page_size as u64)
                && ((i + 1) as u64) * (page_size as u64) <= 65536u64 * 65535u64)
                by(nonlinear_arith)
                requires i < m, m <= 65536, page_size <= 65535;
        }
        total_kbytes += kl;
        i += 1;
    }

    let half_bytes = total_kbytes / 2;
    let mut best_found: bool = false;
    let mut best_piv: usize = 1;
    let mut best_diff: u64 = u64::MAX;

    let mut left_bytes: u64 = if ins_idx == 0 { new_sep_len as u64 } else { read_internal_slot(page, 0).1 as u64 };
    proof {
        reveal_with_fuel(spec_vint_sum, 2);
        assert(spec_vint_sum(page@, ins_idx as int, new_sep_len as int, 1) == left_bytes as int);
        lemma_vint_sum_mono(page@, n as int, ins_idx as int, new_sep_len as int, 1, m as int);
    }
    let mut piv: usize = 1;
    while piv <= m - 2
        invariant
            1 <= piv <= m - 1,
            m >= 3,
            m == n + 1,
            n == n_keys as usize,
            internal_header_valid(page@, page_size, expected_level, page_count),
            n_keys as int == le_u16(page@, 2),
            INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize <= page.len(),
            page_slots_in_bounds(page@, n as int, min_off as int, page_size as int, false),
            ins_idx <= n_keys,
            cap == (page_size - INTERNAL_HEADER_LEN) as u64,
            left_bytes as int == spec_vint_sum(page@, ins_idx as int, new_sep_len as int, piv as int),
            total_kbytes as int == spec_vint_sum(page@, ins_idx as int, new_sep_len as int, m as int),
            left_bytes <= total_kbytes,
            total_kbytes <= (m as u64) * (page_size as u64),
            best_found ==> {
                let lb = spec_vint_sum(page@, ins_idx as int, new_sep_len as int, best_piv as int);
                let ap = spec_vint_sum(page@, ins_idx as int, new_sep_len as int, best_piv as int + 1);
                &&& 1 <= best_piv && best_piv <= m - 2
                &&& INTERNAL_HEADER_LEN as int + best_piv * (INTERNAL_SLOT_LEN as int) + lb <= page_size as int
                &&& INTERNAL_HEADER_LEN as int + (m - 1 - best_piv) * (INTERNAL_SLOT_LEN as int) + (total_kbytes as int - ap) <= page_size as int
            },
        decreases (m - 1) - piv,
    {
        let piv_len: u64 = if piv == ins_idx as usize {
            new_sep_len as u64
        } else if piv < ins_idx as usize {
            read_internal_slot(page, piv).1 as u64
        } else {
            read_internal_slot(page, piv - 1).1 as u64
        };
        proof {
            lemma_vint_sum_mono(page@, n as int, ins_idx as int, new_sep_len as int, piv as int + 1, m as int);
        }
        let right_bytes = total_kbytes - left_bytes - piv_len;
        proof {
            assert((m as u64) * (page_size as u64) <= 65536u64 * 65535u64
                && (piv as u64) * (INTERNAL_SLOT_LEN as u64) <= 65536u64 * 8u64
                && ((m - 1 - piv) as u64) * (INTERNAL_SLOT_LEN as u64) <= 65536u64 * 8u64)
                by(nonlinear_arith)
                requires 1 <= piv <= m - 2, m <= 65536, page_size <= 65535;
        }
        let left_mass = (piv as u64) * (INTERNAL_SLOT_LEN as u64) + left_bytes;
        let right_mass = ((m - 1 - piv) as u64) * (INTERNAL_SLOT_LEN as u64) + right_bytes;
        if left_mass <= cap && right_mass <= cap {
            #[allow(clippy::manual_abs_diff)]
            let diff = if left_bytes >= half_bytes { left_bytes - half_bytes } else { half_bytes - left_bytes };
            if !best_found || diff < best_diff {
                best_found = true;
                best_piv = piv;
                best_diff = diff;
            }
        }
        left_bytes += piv_len;
        piv += 1;
    }

    if best_found { Some(best_piv as u16) } else { None }
}

#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn inline_upsert_in_place(
    buf: &mut [u8],
    used_len: u32,
    cnt: u16,
    idx: u16,
    found: bool,
    key: &[u8],
    val: &[u8],
) -> (new_used: u32)
    requires
        used_len as usize <= old(buf).len() <= u32::MAX,
        inline_layout_valid(old(buf)@.subrange(0, used_len as int)),
        cnt as int == le_u16(old(buf)@.subrange(0, used_len as int), 2),
        found ==> idx < cnt,
        !found ==> idx <= cnt && cnt < u16::MAX,
        key.len() <= u16::MAX && val.len() <= u16::MAX,
        if found {
            let old_vlen = inline_slot_vlen(old(buf)@.subrange(0, used_len as int), idx as int);
            used_len as int - old_vlen + val.len() <= old(buf).len()
                && used_len as int - old_vlen + val.len() <= u16::MAX as int
                && old_vlen <= used_len as int
        } else {
            used_len as int + 6 + key.len() + val.len() <= old(buf).len()
                && used_len as int + 6 + key.len() + val.len() <= u16::MAX as int
        },
    ensures
        final(buf).len() == old(buf).len(),
        new_used as usize <= final(buf).len(),
    no_unwind
{
    let n = cnt as usize;
    let u = used_len as usize;
    let klen = key.len();
    let vlen = val.len();

    if found {
        let (off, oklen, ovlen) = read_inline_slot(slice_range(buf, 0, u), idx as usize);
        let old_vstart = (off as usize) + (oklen as usize);
        let old_vend = old_vstart + (ovlen as usize);
        let new_u = u - (ovlen as usize) + vlen;
        if vlen != ovlen as usize {
            move_within_checked(buf, old_vend, u, old_vstart + vlen);
            let mut j: usize = (idx as usize) + 1;
            while j < n
                invariant
                    (idx as usize) + 1 <= j <= n,
                    buf.len() == old(buf).len(),
                    buf.len() <= u32::MAX,
                    4 + n * 6 <= u,
                    u <= buf.len(),
                    new_u <= buf.len(),
                    new_u <= u16::MAX as usize,
                decreases n - j,
            {
                let (joff, jkl, jvl) = read_inline_slot(buf, j);
                let updated: u16 = if vlen >= ovlen as usize {
                    joff.wrapping_add((vlen - ovlen as usize) as u16)
                } else {
                    joff.wrapping_sub(((ovlen as usize) - vlen) as u16)
                };
                write_inline_slot(buf, j, updated, jkl, jvl);
                j += 1;
            }
        }
        copy_into(buf, old_vstart, val);
        write_inline_slot(buf, idx as usize, off, oklen, vlen as u16);
        return new_u as u32;
    }

    let entry_len = klen + vlen;
    let new_u = u + 6 + entry_len;
    let ins_payload_off: usize = if (idx as usize) < n {
        read_inline_slot(slice_range(buf, 0, u), idx as usize).0 as usize
    } else {
        u
    };
    let slot_pos = 4 + (idx as usize) * 6;
    if ins_payload_off < u {
        move_within_checked(buf, ins_payload_off, u, ins_payload_off + 6 + entry_len);
    }
    if slot_pos < ins_payload_off {
        move_within_checked(buf, slot_pos, ins_payload_off, slot_pos + 6);
    }
    let mut j: usize = 0;
    while j < idx as usize
        invariant
            j <= (idx as usize),
            (idx as usize) <= n,
            buf.len() == old(buf).len(),
            buf.len() <= u32::MAX,
            4 + (n + 1) * 6 <= new_u,
            new_u <= buf.len(),
            new_u <= u16::MAX as usize,
        decreases (idx as usize) - j,
    {
        let (joff, jkl, jvl) = read_inline_slot(buf, j);
        write_inline_slot(buf, j, joff.wrapping_add(6), jkl, jvl);
        j += 1;
    }
    let new_off = ins_payload_off + 6;
    write_inline_slot(buf, idx as usize, new_off as u16, klen as u16, vlen as u16);
    copy_into(buf, new_off, key);
    copy_into(buf, new_off + klen, val);
    let delta = (6 + entry_len) as u16;
    let mut j2: usize = (idx as usize) + 1;
    while j2 < n + 1
        invariant
            (idx as usize) + 1 <= j2 <= n + 1,
            buf.len() == old(buf).len(),
            buf.len() <= u32::MAX,
            4 + (n + 1) * 6 <= new_u,
            new_u <= buf.len(),
            new_u <= u16::MAX as usize,
        decreases (n + 1) - j2,
    {
        let (joff, jkl, jvl) = read_inline_slot(buf, j2);
        write_inline_slot(buf, j2, joff.wrapping_add(delta), jkl, jvl);
        j2 += 1;
    }
    write_u16_le(buf, 2, cnt + 1);
    new_u as u32
}

#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn inline_remove_in_place(buf: &mut [u8], used_len: u32, cnt: u16, idx: u16) -> (new_used: u32)
    requires
        used_len as usize <= old(buf).len() <= u32::MAX,
        inline_layout_valid(old(buf)@.subrange(0, used_len as int)),
        cnt as int == le_u16(old(buf)@.subrange(0, used_len as int), 2),
        idx < cnt,
    ensures
        final(buf).len() == old(buf).len(),
        new_used <= used_len,
    no_unwind
{
    let n = cnt as usize;
    let u = used_len as usize;
    let (off, klen, vlen) = read_inline_slot(slice_range(buf, 0, u), idx as usize);
    let entry_len = (klen as usize) + (vlen as usize);
    let pstart = off as usize;
    let pend = pstart + entry_len;
    let slot_after = 4 + ((idx as usize) + 1) * 6;

    if slot_after < pstart {
        move_within_checked(buf, slot_after, pstart, slot_after - 6);
    }
    if pend < u {
        move_within_checked(buf, pend, u, pstart - 6);
    }
    let mut j: usize = 0;
    while j < idx as usize
        invariant
            j <= (idx as usize),
            (idx as usize) < n,
            buf.len() == old(buf).len(),
            buf.len() <= u32::MAX,
            4 + n * 6 <= u,
            u <= buf.len(),
        decreases (idx as usize) - j,
    {
        let (joff, jkl, jvl) = read_inline_slot(buf, j);
        write_inline_slot(buf, j, joff.wrapping_sub(6), jkl, jvl);
        j += 1;
    }
    let delta = (6 + entry_len) as u16;
    let mut j2: usize = idx as usize;
    while j2 < n - 1
        invariant
            (idx as usize) <= j2 <= n - 1,
            buf.len() == old(buf).len(),
            buf.len() <= u32::MAX,
            4 + n * 6 <= u,
            u <= buf.len(),
        decreases (n - 1) - j2,
    {
        let (joff, jkl, jvl) = read_inline_slot(buf, j2);
        write_inline_slot(buf, j2, joff.wrapping_sub(delta), jkl, jvl);
        j2 += 1;
    }
    write_u16_le(buf, 2, cnt - 1);
    (u - 6 - entry_len) as u32
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_create_new_root(
    buf: &mut [u8],
    new_root_id: u32,
    new_level: u8,
    page_size: u16,
    leftmost: u32,
    right_child: u32,
    sep_ref: KeyRef,
    input_key: &[u8],
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        1 <= new_level <= MAX_TREE_HEIGHT,
        new_root_id < new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        INTERNAL_HEADER_LEN as int + INTERNAL_SLOT_LEN as int + sep_ref.len as int <= page_size as int,
        sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
        !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= old(buf).len(),
        !sep_ref.is_input ==> {
            let rb = PAGED_HEADER_LEN as int + new_root_id as int * page_size as int;
            (sep_ref.start as int) + (sep_ref.len as int) <= rb || rb + page_size as int <= sep_ref.start as int
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(PAGED_HEADER_LEN as int + new_root_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + new_root_id as int * page_size as int + page_size as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    let rbase = page_offset(new_root_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let psize = page_size as usize;
    zero_range(buf, rbase, psize);
    let klen = sep_ref.len as usize;
    let koff = psize - klen;
    if klen > 0 {
        copy_key_ref(buf, rbase + koff, sep_ref, input_key);
    }
    buf[rbase] = PAGE_KIND_INTERNAL;
    buf[rbase + 1] = new_level;
    write_u16_le(buf, rbase + 2, 1);
    write_u32_le(buf, rbase + 4, leftmost);
    write_u16_le(buf, rbase + INTERNAL_HEADER_LEN as usize, koff as u16);
    write_u16_le(buf, rbase + INTERNAL_HEADER_LEN as usize + 2, sep_ref.len);
    write_u32_le(buf, rbase + INTERNAL_HEADER_LEN as usize + 4, right_child);
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_insert_internal(
    buf: &mut [u8],
    cur_id: u32,
    page_size: u16,
    ins_idx: u16,
    min_off: u16,
    sep_ref: KeyRef,
    new_rchild: u32,
    input_key: &[u8],
    Ghost(expected_level): Ghost<u8>,
    Ghost(old_page_count): Ghost<u32>,
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        expected_level >= 1,
        cur_id < old_page_count <= new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        ({
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            let pg = old(buf)@.subrange(cb, cb + page_size as int);
            let nk = le_u16(pg, 2);
            let dir_end = INTERNAL_HEADER_LEN as int + nk * INTERNAL_SLOT_LEN as int;
            &&& internal_header_valid(pg, page_size, expected_level, old_page_count)
            &&& ins_idx as int <= nk
            &&& dir_end <= min_off as int <= page_size as int
            &&& page_slots_in_bounds(pg, nk, min_off as int, page_size as int, false)
            &&& page_slots_non_overlapping(pg, nk, false)
            &&& dir_end + INTERNAL_SLOT_LEN as int + spec_sum_slot_totals(pg, nk, false) + sep_ref.len as int <= page_size as int
        }),
        sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
        !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= old(buf).len(),
        !sep_ref.is_input ==> {
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            (sep_ref.start as int) + (sep_ref.len as int) <= cb || cb + page_size as int <= sep_ref.start as int
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(PAGED_HEADER_LEN as int + cur_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + cur_id as int * page_size as int + page_size as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    let cbase = page_offset(cur_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let psize = page_size as usize;
    let n_keys = read_contained_u16(buf, cbase + 2);
    let n = n_keys as usize;
    let new_dir_end = (INTERNAL_HEADER_LEN as usize) + (n + 1) * (INTERNAL_SLOT_LEN as usize);
    let klen = sep_ref.len as usize;

    let mut free_hi = min_off as usize;
    if free_hi < new_dir_end + klen {
        let (_, tail) = buf.split_at_mut(cbase);
        let (page_mut, _) = tail.split_at_mut(psize);
        proof {
            assert(page_mut@ =~= old(buf)@.subrange(cbase as int, cbase as int + psize as int));
        }
        free_hi = compact_internal_raw(
            page_mut, page_size, n_keys, Ghost(min_off),
            Ghost(expected_level), Ghost(old_page_count),
        ) as usize;
    }

    let new_off = free_hi - klen;
    if klen > 0 {
        copy_key_ref(buf, cbase + new_off, sep_ref, input_key);
    }

    let slot_start = cbase + (INTERNAL_HEADER_LEN as usize) + (ins_idx as usize) * (INTERNAL_SLOT_LEN as usize);
    let slot_end = cbase + (INTERNAL_HEADER_LEN as usize) + n * (INTERNAL_SLOT_LEN as usize);
    if slot_start < slot_end {
        move_within_checked(buf, slot_start, slot_end, slot_start + INTERNAL_SLOT_LEN as usize);
    }
    write_u16_le(buf, slot_start, new_off as u16);
    write_u16_le(buf, slot_start + 2, sep_ref.len);
    write_u32_le(buf, slot_start + 4, new_rchild);
    write_u16_le(buf, cbase + 2, n_keys + 1);
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn populate_split_internal_right(
    buf: &mut [u8],
    cur_id: u32,
    right_id: u32,
    level: u8,
    page_size: u16,
    ins_idx: u16,
    piv: u16,
    Ghost(min_off): Ghost<u16>,
    sep_ref: KeyRef,
    new_rchild: u32,
    input_key: &[u8],
    Ghost(old_page_count): Ghost<u32>,
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        1 <= level <= MAX_TREE_HEIGHT,
        cur_id < old_page_count <= right_id < new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        ({
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            let pg = old(buf)@.subrange(cb, cb + page_size as int);
            let nk = le_u16(pg, 2);
            let dir_end = INTERNAL_HEADER_LEN as int + nk * INTERNAL_SLOT_LEN as int;
            &&& internal_header_valid(pg, page_size, level, old_page_count)
            &&& nk >= 2
            &&& ins_idx as int <= nk
            &&& 1 <= piv as int && (piv as int) <= nk - 1
            &&& dir_end <= min_off as int <= page_size as int
            &&& page_slots_in_bounds(pg, nk, min_off as int, page_size as int, false)
            &&& INTERNAL_HEADER_LEN as int + (nk - piv as int) * (INTERNAL_SLOT_LEN as int)
                + (spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, nk + 1)
                    - spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, piv as int + 1)) <= page_size as int
        }),
        sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
        !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= old(buf).len(),
        !sep_ref.is_input ==> {
            let rb = PAGED_HEADER_LEN as int + right_id as int * page_size as int;
            (sep_ref.start as int) + (sep_ref.len as int) <= rb || rb + page_size as int <= sep_ref.start as int
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(PAGED_HEADER_LEN as int + right_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + right_id as int * page_size as int + page_size as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    let cbase = page_offset(cur_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let rbase = page_offset(right_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let psize = page_size as usize;
    proof {
        assert(cbase + psize <= rbase) by(nonlinear_arith)
            requires cur_id < right_id, psize == page_size as usize,
                cbase == PAGED_HEADER_LEN as usize + (cur_id as usize) * psize,
                rbase == PAGED_HEADER_LEN as usize + (right_id as usize) * psize;
    }
    let n_keys = read_contained_u16(buf, cbase + 2);
    let n = n_keys as usize;
    let piv_u = piv as usize;
    let ins_u = ins_idx as usize;
    let right_n = n - piv_u;
    proof {
        assert(INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize <= psize);
        assert(right_n < n);
        assert(INTERNAL_HEADER_LEN as usize + right_n * INTERNAL_SLOT_LEN as usize <= psize);
    }

    zero_range(buf, rbase, psize);
    let right_leftmost: u32 = if piv_u == ins_u {
        new_rchild
    } else if piv_u < ins_u {
        read_internal_slot(slice_range(buf, cbase, cbase + psize), piv_u).2
    } else {
        read_internal_slot(slice_range(buf, cbase, cbase + psize), piv_u - 1).2
    };

    buf[rbase] = PAGE_KIND_INTERNAL;
    buf[rbase + 1] = level;
    write_u16_le(buf, rbase + 2, right_n as u16);
    write_u32_le(buf, rbase + 4, right_leftmost);

    let ghost r_dir_end: usize =
        ((INTERNAL_HEADER_LEN as usize) + right_n * (INTERNAL_SLOT_LEN as usize)) as usize;
    let mut r_free_hi: usize = psize;
    let mut j: usize = 0;
    while j < right_n
        invariant
            j <= right_n,
            right_n == n - piv_u,
            n == n_keys as usize,
            1 <= piv_u <= n - 1,
            ins_u <= n,
            psize == page_size as usize,
            buf.len() == old(buf).len(),
            cbase == PAGED_HEADER_LEN as usize + (cur_id as usize) * psize,
            rbase == PAGED_HEADER_LEN as usize + (right_id as usize) * psize,
            cbase + psize <= rbase,
            rbase + psize <= buf.len() <= u32::MAX,
            r_dir_end == INTERNAL_HEADER_LEN as usize + right_n * INTERNAL_SLOT_LEN as usize,
            r_dir_end <= psize,
            r_free_hi <= psize,
            r_free_hi as int == psize as int
                - (spec_vint_sum(old(buf)@.subrange(cbase as int, cbase as int + psize as int), ins_u as int, sep_ref.len as int, piv_u as int + 1 + j as int)
                    - spec_vint_sum(old(buf)@.subrange(cbase as int, cbase as int + psize as int), ins_u as int, sep_ref.len as int, piv_u as int + 1)),
            r_dir_end as int
                + (spec_vint_sum(old(buf)@.subrange(cbase as int, cbase as int + psize as int), ins_u as int, sep_ref.len as int, n as int + 1)
                    - spec_vint_sum(old(buf)@.subrange(cbase as int, cbase as int + psize as int), ins_u as int, sep_ref.len as int, piv_u as int + 1)) <= psize as int,
            INTERNAL_HEADER_LEN as usize + n * INTERNAL_SLOT_LEN as usize <= min_off as int <= psize,
            page_slots_in_bounds(old(buf)@.subrange(cbase as int, cbase as int + psize as int), n as int, min_off as int, psize as int, false),
            buf@.subrange(cbase as int, cbase as int + psize as int)
                == old(buf)@.subrange(cbase as int, cbase as int + psize as int),
            forall|p: int| 0 <= p < old(buf).len()
                && !(rbase <= p < rbase + psize)
                ==> #[trigger] buf@[p] == old(buf)@[p],
            sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
            !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= buf.len(),
        decreases right_n - j,
    {
        let v = piv_u + 1 + j;
        let (kref, rc): (KeyRef, u32) = if v == ins_u {
            (sep_ref, new_rchild)
        } else {
            let orig_i = if v < ins_u { v } else { v - 1 };
            proof {
                assert(orig_i < n);
                assert((orig_i + 1) * (INTERNAL_SLOT_LEN as usize) <= n * (INTERNAL_SLOT_LEN as usize))
                    by(nonlinear_arith)
                    requires orig_i < n, INTERNAL_SLOT_LEN == 8;
            }
            let cpg = slice_range(buf, cbase, cbase + psize);
            let (koff, kl, child) = read_internal_slot(cpg, orig_i);
            proof {
                assert(cpg@ =~= old(buf)@.subrange(cbase as int, cbase as int + psize as int));
                assert(page_slot_off(cpg@, orig_i as int, false) == koff as int);
                assert((koff as usize) + (kl as usize) <= psize);
            }
            (KeyRef::in_buf((cbase + koff as usize) as u32, kl), child)
        };
        let kl_u = kref.len as usize;
        proof {
            let orig_cpg = old(buf)@.subrange(cbase as int, cbase as int + psize as int);
            lemma_vint_sum_mono(orig_cpg, n as int, ins_u as int, sep_ref.len as int, v as int + 1, n as int + 1);
            assert(kl_u as int == spec_vint_len(orig_cpg, ins_u as int, sep_ref.len as int, v as int));
            assert(r_dir_end + kl_u <= r_free_hi);
        }
        r_free_hi -= kl_u;
        if kl_u > 0 {
            copy_key_ref(buf, rbase + r_free_hi, kref, input_key);
        }
        proof {
            assert((j + 1) * (INTERNAL_SLOT_LEN as usize) <= right_n * (INTERNAL_SLOT_LEN as usize))
                by(nonlinear_arith)
                requires j < right_n, INTERNAL_SLOT_LEN == 8;
            assert((INTERNAL_HEADER_LEN as usize) + (j + 1) * (INTERNAL_SLOT_LEN as usize) <= r_dir_end <= psize);
        }
        let sbase = rbase + (INTERNAL_HEADER_LEN as usize) + j * (INTERNAL_SLOT_LEN as usize);
        write_u16_le(buf, sbase, r_free_hi as u16);
        write_u16_le(buf, sbase + 2, kref.len);
        write_u32_le(buf, sbase + 4, rc);
        j += 1;
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn update_split_internal_left(
    buf: &mut [u8],
    cur_id: u32,
    level: u8,
    page_size: u16,
    ins_idx: u16,
    piv: u16,
    Ghost(min_off): Ghost<u16>,
    sep_ref: KeyRef,
    new_rchild: u32,
    input_key: &[u8],
    Ghost(old_page_count): Ghost<u32>,
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        1 <= level <= MAX_TREE_HEIGHT,
        cur_id < old_page_count <= new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        ({
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            let pg = old(buf)@.subrange(cb, cb + page_size as int);
            let nk = le_u16(pg, 2);
            let dir_end = INTERNAL_HEADER_LEN as int + nk * INTERNAL_SLOT_LEN as int;
            &&& internal_header_valid(pg, page_size, level, old_page_count)
            &&& nk >= 2
            &&& ins_idx as int <= nk
            &&& 1 <= piv as int && (piv as int) <= nk - 1
            &&& dir_end <= min_off as int <= page_size as int
            &&& page_slots_in_bounds(pg, nk, min_off as int, page_size as int, false)
            &&& page_slots_non_overlapping(pg, nk, false)
            &&& INTERNAL_HEADER_LEN as int + (piv as int) * (INTERNAL_SLOT_LEN as int)
                + spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, piv as int) <= page_size as int
        }),
        sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
        !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= old(buf).len(),
        !sep_ref.is_input ==> {
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            (sep_ref.start as int) + (sep_ref.len as int) <= cb || cb + page_size as int <= sep_ref.start as int
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(PAGED_HEADER_LEN as int + cur_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + cur_id as int * page_size as int + page_size as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    let cbase = page_offset(cur_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let psize = page_size as usize;
    let piv_u = piv as usize;
    let ins_u = ins_idx as usize;

    if ins_u >= piv_u {
        let (_, tail) = buf.split_at_mut(cbase);
        let (cpage, _) = tail.split_at_mut(psize);
        proof {
            assert(cpage@ =~= old(buf)@.subrange(cbase as int, cbase as int + psize as int));
        }
        let _ = compact_internal_raw(
            cpage, page_size, piv, Ghost(min_off),
            Ghost(level), Ghost(old_page_count),
        );
    } else if piv_u == 1 {
        let old_leftmost = read_contained_word(buf, cbase + 4);
        let kl_u = sep_ref.len as usize;
        proof {
            let orig_pg = old(buf)@.subrange(cbase as int, cbase as int + psize as int);
            lemma_vint_left_eq_slot_sum(orig_pg, ins_u as int, kl_u as int, 1);
            assert((INTERNAL_HEADER_LEN as usize) + (INTERNAL_SLOT_LEN as usize) + kl_u <= psize);
        }
        zero_range(buf, cbase, psize);
        let koff = psize - kl_u;
        if kl_u > 0 {
            copy_key_ref(buf, cbase + koff, sep_ref, input_key);
        }
        buf[cbase] = PAGE_KIND_INTERNAL;
        buf[cbase + 1] = level;
        write_u16_le(buf, cbase + 2, 1);
        write_u32_le(buf, cbase + 4, old_leftmost);
        write_u16_le(buf, cbase + INTERNAL_HEADER_LEN as usize, koff as u16);
        write_u16_le(buf, cbase + INTERNAL_HEADER_LEN as usize + 2, sep_ref.len);
        write_u32_le(buf, cbase + INTERNAL_HEADER_LEN as usize + 4, new_rchild);
    } else {
        let keep_n = (piv_u - 1) as u16;
        let free_hi: usize = {
            let (_, tail) = buf.split_at_mut(cbase);
            let (cpage, _) = tail.split_at_mut(psize);
            proof {
                assert(cpage@ =~= old(buf)@.subrange(cbase as int, cbase as int + psize as int));
            }
            compact_internal_raw(
                cpage, page_size, keep_n, Ghost(min_off),
                Ghost(level), Ghost(old_page_count),
            ) as usize
        };
        let ghost new_dir_end: usize =
            ((INTERNAL_HEADER_LEN as usize) + piv_u * (INTERNAL_SLOT_LEN as usize)) as usize;
        let kl_u = sep_ref.len as usize;
        proof {
            let orig_pg = old(buf)@.subrange(cbase as int, cbase as int + psize as int);
            lemma_vint_left_eq_slot_sum(orig_pg, ins_u as int, kl_u as int, piv_u as int);
            assert(free_hi >= new_dir_end + kl_u);
        }
        let new_off = free_hi - kl_u;
        if kl_u > 0 {
            copy_key_ref(buf, cbase + new_off, sep_ref, input_key);
        }
        let slot_start = cbase + (INTERNAL_HEADER_LEN as usize) + ins_u * (INTERNAL_SLOT_LEN as usize);
        let slot_end = cbase + (INTERNAL_HEADER_LEN as usize) + (piv_u - 1) * (INTERNAL_SLOT_LEN as usize);
        if slot_start < slot_end {
            move_within_checked(buf, slot_start, slot_end, slot_start + INTERNAL_SLOT_LEN as usize);
        }
        write_u16_le(buf, slot_start, new_off as u16);
        write_u16_le(buf, slot_start + 2, sep_ref.len);
        write_u32_le(buf, slot_start + 4, new_rchild);
        write_u16_le(buf, cbase + 2, piv);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_split_internal(
    buf: &mut [u8],
    cur_id: u32,
    right_id: u32,
    level: u8,
    page_size: u16,
    ins_idx: u16,
    piv: u16,
    Ghost(min_off): Ghost<u16>,
    sep_ref: KeyRef,
    new_rchild: u32,
    input_key: &[u8],
    Ghost(old_page_count): Ghost<u32>,
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        1 <= level <= MAX_TREE_HEIGHT,
        cur_id < old_page_count <= right_id < new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        ({
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            let pg = old(buf)@.subrange(cb, cb + page_size as int);
            let nk = le_u16(pg, 2);
            let dir_end = INTERNAL_HEADER_LEN as int + nk * INTERNAL_SLOT_LEN as int;
            &&& internal_header_valid(pg, page_size, level, old_page_count)
            &&& nk >= 2
            &&& ins_idx as int <= nk
            &&& 1 <= piv as int && (piv as int) <= nk - 1
            &&& dir_end <= min_off as int <= page_size as int
            &&& page_slots_in_bounds(pg, nk, min_off as int, page_size as int, false)
            &&& page_slots_non_overlapping(pg, nk, false)
            &&& INTERNAL_HEADER_LEN as int + (piv as int) * (INTERNAL_SLOT_LEN as int)
                + spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, piv as int) <= page_size as int
            &&& INTERNAL_HEADER_LEN as int + (nk - piv as int) * (INTERNAL_SLOT_LEN as int)
                + (spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, nk + 1)
                    - spec_vint_sum(pg, ins_idx as int, sep_ref.len as int, piv as int + 1)) <= page_size as int
        }),
        sep_ref.is_input ==> sep_ref.len as usize == input_key.len(),
        !sep_ref.is_input ==> (sep_ref.start as usize) + (sep_ref.len as usize) <= old(buf).len(),
        !sep_ref.is_input ==> {
            let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
            let rb = PAGED_HEADER_LEN as int + right_id as int * page_size as int;
            &&& ((sep_ref.start as int) + (sep_ref.len as int) <= cb || cb + page_size as int <= sep_ref.start as int)
            &&& ((sep_ref.start as int) + (sep_ref.len as int) <= rb || rb + page_size as int <= sep_ref.start as int)
        },
    ensures
        final(buf).len() == old(buf).len(),
        forall|p: int| 0 <= p < old(buf).len()
            && !(PAGED_HEADER_LEN as int + cur_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + cur_id as int * page_size as int + page_size as int)
            && !(PAGED_HEADER_LEN as int + right_id as int * page_size as int <= p
                 < PAGED_HEADER_LEN as int + right_id as int * page_size as int + page_size as int)
            ==> #[trigger] final(buf)@[p] == old(buf)@[p],
    no_unwind
{
    populate_split_internal_right(
        buf, cur_id, right_id, level, page_size, ins_idx, piv, Ghost(min_off),
        sep_ref, new_rchild, input_key, Ghost(old_page_count), Ghost(new_page_count),
    );
    proof {
        let cb = PAGED_HEADER_LEN as int + cur_id as int * page_size as int;
        let rb = PAGED_HEADER_LEN as int + right_id as int * page_size as int;
        assert(cb + page_size as int <= rb && rb + page_size as int <= buf.len()) by(nonlinear_arith)
            requires cur_id < right_id < new_page_count, page_size >= MIN_PAGE_SIZE,
                cb == PAGED_HEADER_LEN as int + cur_id as int * page_size as int,
                rb == PAGED_HEADER_LEN as int + right_id as int * page_size as int,
                PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= buf.len();
        assert(buf@.subrange(cb, cb + page_size as int) =~= old(buf)@.subrange(cb, cb + page_size as int));
    }
    update_split_internal_left(
        buf, cur_id, level, page_size, ins_idx, piv, Ghost(min_off),
        sep_ref, new_rchild, input_key, Ghost(old_page_count), Ghost(new_page_count),
    );
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn update_split_leaf_left(
    lpage: &mut [u8],
    right_id: u32,
    page_size: u16,
    slot_idx: u16,
    found: bool,
    mid: u16,
    key: &[u8],
    val: &[u8],
)
    requires
        ({
            let pg = old(lpage)@;
            let n = le_u16(pg, 2);
            let m = n + (if found { 0int } else { 1int });
            let entry_len = key.len() + val.len();
            let left_v = spec_vleaf_sum(pg, slot_idx as int, found, entry_len as int, mid as int);
            &&& leaf_header_valid(pg, page_size)
            &&& page_slots_in_bounds(pg, n, le_u16(pg, 6), page_size as int, true)
            &&& page_slots_non_overlapping(pg, n, true)
            &&& (found ==> slot_idx < n)
            &&& (!found ==> slot_idx <= n)
            &&& 1 <= mid as int && (mid as int) < m
            &&& LEAF_HEADER_LEN as int + (mid as int) * (LEAF_SLOT_LEN as int) + left_v <= page_size as int
        }),
        key.len() + val.len() + LEAF_SLOT_LEN as usize <= (page_size - LEAF_HEADER_LEN) as usize,
    ensures
        final(lpage).len() == old(lpage).len(),
    no_unwind
{
    let ghost n = le_u16(lpage@, 2) as usize;
    let mid_u = mid as usize;
    let sidx_u = slot_idx as usize;
    let klen = key.len();
    let vlen = val.len();
    let entry_len = klen + vlen;
    let ghost pre_l = lpage@;
    write_u32_le(lpage, 8, right_id);

    if found {
        let new_lo = (LEAF_HEADER_LEN as usize) + mid_u * (LEAF_SLOT_LEN as usize);
        write_u16_le(lpage, 2, mid);
        write_u16_le(lpage, 4, new_lo as u16);
        proof {
            lemma_header_write_preserves_leaf_slots(pre_l, lpage@, n as int);
            lemma_sum_slot_totals_eq(pre_l, lpage@, mid_u as int, true);
        }
        if sidx_u < mid_u {
            let fh = read_contained_u16(lpage, 6);
            let ghost before_zero = lpage@;
            write_leaf_slot(lpage, sidx_u, fh, 0, 0);
            proof {
                lemma_sum_slot_totals_update(before_zero, lpage@, mid_u as int, sidx_u as int, true);
                lemma_vleaf_left_eq_slot_sum(pre_l, sidx_u as int, true, entry_len as int, mid_u as int);
            }
            let new_fh = compact_leaf_raw(lpage, page_size) as usize;
            let new_off = new_fh - entry_len;
            copy_into(lpage, new_off, key);
            copy_into(lpage, new_off + klen, val);
            write_leaf_slot(lpage, sidx_u, new_off as u16, klen as u16, vlen as u16);
            write_u16_le(lpage, 6, new_off as u16);
        } else {
            let _ = compact_leaf_raw(lpage, page_size);
        }
    } else if sidx_u < mid_u {
        let keep_n = mid_u - 1;
        let keep_lo = (LEAF_HEADER_LEN as usize) + keep_n * (LEAF_SLOT_LEN as usize);
        write_u16_le(lpage, 2, keep_n as u16);
        write_u16_le(lpage, 4, keep_lo as u16);
        proof {
            lemma_header_write_preserves_leaf_slots(pre_l, lpage@, n as int);
            lemma_sum_slot_totals_eq(pre_l, lpage@, keep_n as int, true);
            lemma_vleaf_left_eq_slot_sum(pre_l, sidx_u as int, false, entry_len as int, mid_u as int);
        }
        let new_fh = compact_leaf_raw(lpage, page_size) as usize;
        let final_lo = (LEAF_HEADER_LEN as usize) + mid_u * (LEAF_SLOT_LEN as usize);
        let new_off = new_fh - entry_len;
        copy_into(lpage, new_off, key);
        copy_into(lpage, new_off + klen, val);
        let sstart = (LEAF_HEADER_LEN as usize) + sidx_u * (LEAF_SLOT_LEN as usize);
        let send = (LEAF_HEADER_LEN as usize) + keep_n * (LEAF_SLOT_LEN as usize);
        if sstart < send {
            move_within_checked(lpage, sstart, send, sstart + LEAF_SLOT_LEN as usize);
        }
        write_leaf_slot(lpage, sidx_u, new_off as u16, klen as u16, vlen as u16);
        write_u16_le(lpage, 2, mid);
        write_u16_le(lpage, 4, final_lo as u16);
        write_u16_le(lpage, 6, new_off as u16);
    } else {
        let new_lo = (LEAF_HEADER_LEN as usize) + mid_u * (LEAF_SLOT_LEN as usize);
        write_u16_le(lpage, 2, mid);
        write_u16_le(lpage, 4, new_lo as u16);
        proof { lemma_header_write_preserves_leaf_slots(pre_l, lpage@, n as int); }
        let _ = compact_leaf_raw(lpage, page_size);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_split_leaf(
    buf: &mut [u8],
    left_id: u32,
    right_id: u32,
    page_size: u16,
    slot_idx: u16,
    found: bool,
    mid: u16,
    key: &[u8],
    val: &[u8],
    Ghost(new_page_count): Ghost<u32>,
)
    requires
        old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        left_id < right_id < new_page_count,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int <= old(buf).len(),
        key.len() + val.len() + LEAF_SLOT_LEN as usize <= (page_size - LEAF_HEADER_LEN) as usize,
        ({
            let lb = PAGED_HEADER_LEN as int + left_id as int * page_size as int;
            let pg = old(buf)@.subrange(lb, lb + page_size as int);
            let n = le_u16(pg, 2);
            let m = n + (if found { 0int } else { 1int });
            let entry_len = key.len() + val.len();
            let total_v = spec_vleaf_sum(pg, slot_idx as int, found, entry_len as int, m);
            let left_v = spec_vleaf_sum(pg, slot_idx as int, found, entry_len as int, mid as int);
            &&& leaf_header_valid(pg, page_size)
            &&& page_slots_in_bounds(pg, n, le_u16(pg, 6), page_size as int, true)
            &&& page_slots_non_overlapping(pg, n, true)
            &&& (found ==> slot_idx < n)
            &&& (!found ==> slot_idx <= n)
            &&& 1 <= mid as int && (mid as int) < m
            &&& LEAF_HEADER_LEN as int + (mid as int) * (LEAF_SLOT_LEN as int) + left_v <= page_size as int
            &&& LEAF_HEADER_LEN as int + (m - mid as int) * (LEAF_SLOT_LEN as int) + (total_v - left_v) <= page_size as int
        }),
    ensures
        final(buf).len() == old(buf).len(),
    no_unwind
{
    let lbase = page_offset(left_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let rbase = page_offset(right_id, page_size, Ghost(new_page_count), Ghost(buf.len() as int));
    let psize = page_size as usize;
    proof {
        assert(lbase + psize <= rbase) by(nonlinear_arith)
            requires left_id < right_id, psize == page_size as usize,
                lbase == PAGED_HEADER_LEN as usize + (left_id as usize) * psize,
                rbase == PAGED_HEADER_LEN as usize + (right_id as usize) * psize;
    }
    let n_entries = read_contained_u16(buf, lbase + 2);
    let old_next_leaf = read_contained_word(buf, lbase + 8);
    let n = n_entries as usize;
    let m = if found { n } else { n + 1 };
    let mid_u = mid as usize;
    let sidx_u = slot_idx as usize;
    let right_n = m - mid_u;
    let klen = key.len();
    let vlen = val.len();
    let entry_len = klen + vlen;

    proof {
        let orig_lpg = old(buf)@.subrange(lbase as int, lbase as int + psize as int);
        lemma_vleaf_sum_mono(orig_lpg, n as int, sidx_u as int, found, entry_len as int, mid_u as int, m as int);
    }
    let r_free_lo = (LEAF_HEADER_LEN as usize) + right_n * (LEAF_SLOT_LEN as usize);
    zero_range(buf, rbase, psize);
    buf[rbase] = PAGE_KIND_LEAF;
    buf[rbase + 1] = 0;
    write_u16_le(buf, rbase + 2, right_n as u16);
    write_u16_le(buf, rbase + 4, r_free_lo as u16);
    write_u32_le(buf, rbase + 8, old_next_leaf);

    let mut r_free_hi: usize = psize;
    let mut j: usize = 0;
    while j < right_n
        invariant
            j <= right_n,
            right_n == m - mid_u,
            m == (if found { n as int } else { n + 1 }),
            n == n_entries as usize,
            1 <= mid_u < m,
            found ==> sidx_u < n,
            !found ==> sidx_u <= n,
            psize == page_size as usize,
            buf.len() == old(buf).len(),
            lbase == PAGED_HEADER_LEN as usize + (left_id as usize) * psize,
            rbase == PAGED_HEADER_LEN as usize + (right_id as usize) * psize,
            lbase + psize <= rbase,
            rbase + psize <= buf.len() <= u32::MAX,
            LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= psize,
            r_free_lo == LEAF_HEADER_LEN as usize + right_n * LEAF_SLOT_LEN as usize,
            r_free_lo <= psize,
            r_free_hi <= psize,
            ({
                let orig_lpg = old(buf)@.subrange(lbase as int, lbase as int + psize as int);
                &&& r_free_hi as int == psize as int
                    - (spec_vleaf_sum(orig_lpg, sidx_u as int, found, entry_len as int, mid_u as int + j as int)
                        - spec_vleaf_sum(orig_lpg, sidx_u as int, found, entry_len as int, mid_u as int))
                &&& r_free_lo as int
                    + (spec_vleaf_sum(orig_lpg, sidx_u as int, found, entry_len as int, m as int)
                        - spec_vleaf_sum(orig_lpg, sidx_u as int, found, entry_len as int, mid_u as int)) <= psize as int
            }),
            page_slots_in_bounds(
                old(buf)@.subrange(lbase as int, lbase as int + psize as int),
                n as int,
                le_u16(old(buf)@.subrange(lbase as int, lbase as int + psize as int), 6),
                psize as int,
                true,
            ),
            buf@.subrange(lbase as int, lbase as int + psize as int)
                == old(buf)@.subrange(lbase as int, lbase as int + psize as int),
            entry_len == klen + vlen,
            klen == key.len() && vlen == val.len(),
        decreases right_n - j,
    {
        let v = mid_u + j;
        proof {
            let orig_lpg = old(buf)@.subrange(lbase as int, lbase as int + psize as int);
            assert((j + 1) * (LEAF_SLOT_LEN as usize) <= right_n * (LEAF_SLOT_LEN as usize))
                by(nonlinear_arith)
                requires j < right_n, LEAF_SLOT_LEN == 6;
            assert((LEAF_HEADER_LEN as usize) + (j + 1) * (LEAF_SLOT_LEN as usize) <= r_free_lo <= psize);
            lemma_vleaf_sum_mono(orig_lpg, n as int, sidx_u as int, found, entry_len as int, v as int + 1, m as int);
        }
        if v == sidx_u {
            r_free_hi -= entry_len;
            copy_into(buf, rbase + r_free_hi, key);
            copy_into(buf, rbase + r_free_hi + klen, val);
            let sbase = rbase + (LEAF_HEADER_LEN as usize) + j * (LEAF_SLOT_LEN as usize);
            write_u16_le(buf, sbase, r_free_hi as u16);
            write_u16_le(buf, sbase + 2, klen as u16);
            write_u16_le(buf, sbase + 4, vlen as u16);
        } else {
            let orig_i = if found || v < sidx_u { v } else { v - 1 };
            proof {
                assert(orig_i < n);
                assert((orig_i + 1) * (LEAF_SLOT_LEN as usize) <= n * (LEAF_SLOT_LEN as usize))
                    by(nonlinear_arith)
                    requires orig_i < n, LEAF_SLOT_LEN == 6;
            }
            let lpg = slice_range(buf, lbase, lbase + psize);
            let (off, okl, ovl) = read_leaf_slot(lpg, orig_i);
            let total = (okl as usize) + (ovl as usize);
            proof {
                let orig_lpg = old(buf)@.subrange(lbase as int, lbase as int + psize as int);
                assert(lpg@ =~= orig_lpg);
                assert(page_slot_off(lpg@, orig_i as int, true) == off as int);
                assert(total == page_slot_total(lpg@, orig_i as int, true));
                assert(total as int == spec_vleaf_len(orig_lpg, sidx_u as int, found, entry_len as int, v as int));
                if total > 0 {
                    assert((off as usize) + total <= psize);
                }
            }
            r_free_hi -= total;
            if total > 0 {
                move_within_checked(buf, lbase + off as usize, lbase + off as usize + total, rbase + r_free_hi);
            }
            let sbase = rbase + (LEAF_HEADER_LEN as usize) + j * (LEAF_SLOT_LEN as usize);
            write_u16_le(buf, sbase, r_free_hi as u16);
            write_u16_le(buf, sbase + 2, okl);
            write_u16_le(buf, sbase + 4, ovl);
        }
        j += 1;
    }
    write_u16_le(buf, rbase + 6, r_free_hi as u16);

    let (_, tail) = buf.split_at_mut(lbase);
    let (lpage, _) = tail.split_at_mut(psize);
    proof {
        assert(lpage@ =~= old(buf)@.subrange(lbase as int, lbase as int + psize as int));
    }
    update_split_leaf_left(lpage, right_id, page_size, slot_idx, found, mid, key, val);
}

#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_leaf_upsert_no_split(
    page: &mut [u8],
    page_size: u16,
    slot_idx: u16,
    found: bool,
    key: &[u8],
    val: &[u8],
)
    requires
        leaf_header_valid(old(page)@, page_size),
        page_slots_in_bounds(old(page)@, le_u16(old(page)@, 2), le_u16(old(page)@, 6), page_size as int, true),
        page_slots_non_overlapping(old(page)@, le_u16(old(page)@, 2), true),
        found ==> slot_idx < le_u16(old(page)@, 2),
        !found ==> slot_idx <= le_u16(old(page)@, 2),
        key.len() + val.len() + LEAF_SLOT_LEN as usize <= (page_size - LEAF_HEADER_LEN) as usize,
        if found {
            let n = le_u16(old(page)@, 2);
            let old_tot = page_slot_total(old(page)@, slot_idx as int, true);
            key.len() + val.len() <= old_tot
                || le_u16(old(page)@, 4) + (spec_sum_slot_totals(old(page)@, n, true) - old_tot) + key.len() + val.len() <= page_size as int
        } else {
            let n = le_u16(old(page)@, 2);
            le_u16(old(page)@, 4) + LEAF_SLOT_LEN as int + spec_sum_slot_totals(old(page)@, n, true) + key.len() + val.len() <= page_size as int
        },
    ensures
        final(page).len() == old(page).len(),
    no_unwind
{
    let n_entries = read_contained_u16(page, 2);
    let free_lo = read_contained_u16(page, 4) as usize;
    let mut free_hi = read_contained_u16(page, 6) as usize;
    let n = n_entries as usize;
    let sidx = slot_idx as usize;
    let klen = key.len();
    let vlen = val.len();
    let entry_len = klen + vlen;

    if found {
        let (off, okl, ovl) = read_leaf_slot(page, sidx);
        let old_total = (okl as usize) + (ovl as usize);
        if entry_len <= old_total {
            let off_u = off as usize;
            copy_into(page, off_u, key);
            copy_into(page, off_u + klen, val);
            write_leaf_slot(page, sidx, off, klen as u16, vlen as u16);
            return;
        }
        if free_hi - free_lo < entry_len {
            let ghost pre_zero = page@;
            write_leaf_slot(page, sidx, free_hi as u16, 0, 0);
            proof {
                lemma_sum_slot_totals_update(pre_zero, page@, n as int, sidx as int, true);
            }
            free_hi = compact_leaf_raw(page, page_size) as usize;
        }
        let new_off = free_hi - entry_len;
        copy_into(page, new_off, key);
        copy_into(page, new_off + klen, val);
        write_leaf_slot(page, sidx, new_off as u16, klen as u16, vlen as u16);
        write_u16_le(page, 6, new_off as u16);
        return;
    }

    let needed = entry_len + (LEAF_SLOT_LEN as usize);
    if free_hi - free_lo < needed {
        free_hi = compact_leaf_raw(page, page_size) as usize;
    }
    let new_off = free_hi - entry_len;
    copy_into(page, new_off, key);
    copy_into(page, new_off + klen, val);

    let sstart = (LEAF_HEADER_LEN as usize) + sidx * (LEAF_SLOT_LEN as usize);
    let send = (LEAF_HEADER_LEN as usize) + n * (LEAF_SLOT_LEN as usize);
    if sstart < send {
        move_within_checked(page, sstart, send, sstart + LEAF_SLOT_LEN as usize);
    }
    write_leaf_slot(page, sidx, new_off as u16, klen as u16, vlen as u16);
    write_u16_le(page, 2, n_entries + 1);
    write_u16_le(page, 4, (free_lo + LEAF_SLOT_LEN as usize) as u16);
    write_u16_le(page, 6, new_off as u16);
}

/// Populates one leaf page during inline-root to paged B+tree promotion from the virtual inline sequence
/// `[start_v .. start_v + count_v)` and returns `(first_slot_off, first_slot_klen)`.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn populate_promoted_leaf(
    buf: &mut [u8],
    u: usize,
    dst_base: usize,
    page_size: u16,
    next_leaf: u32,
    start_v: usize,
    count_v: usize,
    Ghost(n): Ghost<usize>,
    idx: u16,
    found: bool,
    key: &[u8],
    val: &[u8],
) -> (res: (u16, u16))
    requires
        page_size >= MIN_PAGE_SIZE,
        u <= page_size as usize,
        u <= dst_base,
        dst_base + (page_size as usize) <= old(buf).len() <= u32::MAX,
        inline_layout_valid(old(buf)@.subrange(0, u as int)),
        n == le_u16(old(buf)@.subrange(0, u as int), 2),
        4 + n * 6 <= u,
        found ==> (idx as usize) < n,
        !found ==> (idx as usize) <= n,
        1 <= count_v,
        start_v + count_v <= (if found { n as int } else { n + 1 }),
        count_v * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize,
        key.len() + val.len() <= (page_size - LEAF_HEADER_LEN - LEAF_SLOT_LEN) as usize,
        ({
            let orig_in = old(buf)@.subrange(0, u as int);
            let elen = (key.len() + val.len()) as int;
            let end_v = (start_v + count_v) as int;
            (LEAF_HEADER_LEN as int) + (count_v as int) * (LEAF_SLOT_LEN as int)
                + (spec_vinline_sum(orig_in, idx as int, found, elen, end_v)
                    - spec_vinline_sum(orig_in, idx as int, found, elen, start_v as int))
                <= page_size as int
        }),
    ensures
        final(buf).len() == old(buf).len(),
        final(buf)@.subrange(0, u as int) == old(buf)@.subrange(0, u as int),
        (res.0 as usize) + (res.1 as usize) <= page_size as usize,
        res.1 as usize == (if start_v == idx as usize {
            key.len()
        } else if found || start_v < idx as usize {
            inline_slot_klen(old(buf)@.subrange(0, u as int), start_v as int) as usize
        } else {
            inline_slot_klen(old(buf)@.subrange(0, u as int), start_v as int - 1) as usize
        }),
    no_unwind
{
    let psize = page_size as usize;
    let klen = key.len();
    let vlen = val.len();
    let entry_len = klen + vlen;
    let ghost end_v: usize = (start_v + count_v) as usize;

    zero_range(buf, dst_base, psize);
    let dst_lo = (LEAF_HEADER_LEN as usize) + count_v * (LEAF_SLOT_LEN as usize);
    buf[dst_base] = PAGE_KIND_LEAF;
    buf[dst_base + 1] = 0;
    write_u16_le(buf, dst_base + 2, count_v as u16);
    write_u16_le(buf, dst_base + 4, dst_lo as u16);
    write_u32_le(buf, dst_base + 8, next_leaf);

    let mut dst_hi: usize = psize;
    let mut first_off: u16 = 0;
    let mut first_klen: u16 = 0;
    let mut j: usize = 0;
    while j < count_v
        invariant
            j <= count_v,
            1 <= count_v,
            end_v == start_v + count_v,
            end_v <= (if found { n as int } else { n + 1 }),
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            u <= psize,
            u <= dst_base,
            dst_base + psize <= buf.len() <= u32::MAX,
            buf.len() == old(buf).len(),
            dst_lo == LEAF_HEADER_LEN as usize + count_v * (LEAF_SLOT_LEN as usize),
            count_v * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize,
            dst_hi <= psize,
            ({
                let orig_in = old(buf)@.subrange(0, u as int);
                &&& dst_hi as int == psize as int
                    - (spec_vinline_sum(orig_in, idx as int, found, entry_len as int, start_v as int + j as int)
                        - spec_vinline_sum(orig_in, idx as int, found, entry_len as int, start_v as int))
                &&& dst_lo as int
                    + (spec_vinline_sum(orig_in, idx as int, found, entry_len as int, end_v as int)
                        - spec_vinline_sum(orig_in, idx as int, found, entry_len as int, start_v as int))
                    <= psize as int
            }),
            j > 0 ==> (
                (first_off as usize) + (first_klen as usize) <= psize
                && first_klen as usize == (if start_v == idx as usize {
                    klen
                } else if found || start_v < idx as usize {
                    inline_slot_klen(old(buf)@.subrange(0, u as int), start_v as int) as usize
                } else {
                    inline_slot_klen(old(buf)@.subrange(0, u as int), start_v as int - 1) as usize
                })
            ),
            buf@.subrange(0, u as int) == old(buf)@.subrange(0, u as int),
            inline_layout_valid(old(buf)@.subrange(0, u as int)),
            n == le_u16(old(buf)@.subrange(0, u as int), 2),
            4 + n * 6 <= u,
            found ==> (idx as usize) < n,
            !found ==> (idx as usize) <= n,
            entry_len == klen + vlen,
            klen == key.len() && vlen == val.len(),
        decreases count_v - j,
    {
        let v = start_v + j;
        proof {
            lemma_vinline_sum_mono(
                old(buf)@.subrange(0, u as int),
                n as int,
                idx as int,
                found,
                entry_len as int,
                v as int + 1,
                end_v as int,
            );
            assert((j as int) * 6 + 6 == (j as int + 1) * 6
                && (j as int + 1) * 6 <= (count_v as int) * 6)
                by(nonlinear_arith)
                requires j < count_v;
            assert((LEAF_HEADER_LEN as usize) + j * (LEAF_SLOT_LEN as usize) + (LEAF_SLOT_LEN as usize) <= dst_lo <= psize);
        }
        let kl_written: u16 = if v == idx as usize {
            dst_hi -= entry_len;
            copy_into(buf, dst_base + dst_hi, key);
            copy_into(buf, dst_base + dst_hi + klen, val);
            let sb = dst_base + (LEAF_HEADER_LEN as usize) + j * (LEAF_SLOT_LEN as usize);
            write_u16_le(buf, sb, dst_hi as u16);
            write_u16_le(buf, sb + 2, klen as u16);
            write_u16_le(buf, sb + 4, vlen as u16);
            klen as u16
        } else {
            let orig_i = if found || v < idx as usize { v } else { v - 1 };
            let (off, okl, ovl) = read_inline_slot(slice_range(buf, 0, u), orig_i);
            let total = (okl as usize) + (ovl as usize);
            dst_hi -= total;
            if total > 0 {
                move_within_checked(buf, off as usize, (off as usize) + total, dst_base + dst_hi);
            }
            let sb = dst_base + (LEAF_HEADER_LEN as usize) + j * (LEAF_SLOT_LEN as usize);
            write_u16_le(buf, sb, dst_hi as u16);
            write_u16_le(buf, sb + 2, okl);
            write_u16_le(buf, sb + 4, ovl);
            okl
        };
        if j == 0 {
            first_off = dst_hi as u16;
            first_klen = kl_written;
        }
        j += 1;
    }
    write_u16_le(buf, dst_base + 6, dst_hi as u16);
    (first_off, first_klen)
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn promote_inline_and_upsert(
    buf: &mut [u8],
    used_len: u32,
    cnt: u16,
    idx: u16,
    found: bool,
    key: &[u8],
    val: &[u8],
    page_size: u16,
) -> (result: Result<u32>)
    requires
        used_len as usize <= old(buf).len() <= u32::MAX,
        page_size >= MIN_PAGE_SIZE,
        inline_layout_valid(old(buf)@.subrange(0, used_len as int)),
        cnt as int == le_u16(old(buf)@.subrange(0, used_len as int), 2),
        found ==> idx < cnt,
        !found ==> idx <= cnt,
        used_len as usize <= page_size as usize,
        key.len() + val.len() + LEAF_SLOT_LEN as usize <= (page_size - LEAF_HEADER_LEN) as usize,
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
    no_unwind
{
    let n = cnt as usize;
    let m = if found { n } else { n + 1 };
    let psize = page_size as usize;
    let cap = (page_size - LEAF_HEADER_LEN) as u64;
    let u = used_len as usize;
    let klen = key.len();
    let vlen = val.len();
    let entry_len = klen + vlen;

    if m < 2 {
        return Err(Error::new(ErrorKind::PageCapacity, 0));
    }

    let mut total_pay: u64 = 0;
    let mut i: usize = 0;
    while i < m
        invariant
            i <= m,
            m == (if found { n as int } else { n + 1 }),
            n == cnt as usize,
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            u == used_len as usize <= psize,
            u <= buf.len() <= u32::MAX,
            buf@ == old(buf)@,
            inline_layout_valid(buf@.subrange(0, u as int)),
            cnt as int == le_u16(buf@.subrange(0, u as int), 2),
            4 + n * 6 <= u,
            found ==> idx < cnt,
            !found ==> idx <= cnt,
            total_pay as int == spec_vinline_sum(old(buf)@.subrange(0, u as int), idx as int, found, entry_len as int, i as int),
            total_pay <= (i as u64) * (psize as u64),
            entry_len <= psize,
        decreases m - i,
    {
        let elen: u64 = if i == idx as usize {
            entry_len as u64
        } else if found || i < idx as usize {
            let (_, kl, vl) = read_inline_slot(slice_range(buf, 0, u), i);
            (kl as u64) + (vl as u64)
        } else {
            let (_, kl, vl) = read_inline_slot(slice_range(buf, 0, u), i - 1);
            (kl as u64) + (vl as u64)
        };
        proof {
            assert(m <= psize && psize <= u16::MAX as usize) by {
                assert(4 + n * 6 <= u <= psize);
            }
            assert(elen <= psize as u64);
            assert((i as u64) * (psize as u64) + (psize as u64) == ((i + 1) as u64) * (psize as u64)
                && ((i + 1) as u64) * (psize as u64) <= 65536u64 * 65535u64)
                by(nonlinear_arith)
                requires i < m, m <= 65536, psize <= 65535;
        }
        total_pay += elen;
        i += 1;
    }

    proof {
        assert((m as u64) * (psize as u64) <= 65536u64 * 65535u64
            && (m as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64)
            by(nonlinear_arith)
            requires m <= 65536, psize <= 65535;
    }
    let total_mass = total_pay + (m as u64) * (LEAF_SLOT_LEN as u64);
    let half_mass = total_mass / 2;
    let mut best_found: bool = false;
    let mut best_mid: usize = 1;
    let mut best_diff: u64 = u64::MAX;
    let mut acc_pay: u64 = 0;
    let mut k: usize = 0;
    while k < m - 1
        invariant
            k <= m - 1,
            m >= 2,
            m == (if found { n as int } else { n + 1 }),
            m <= psize,
            n == cnt as usize,
            psize == page_size as usize,
            page_size >= MIN_PAGE_SIZE,
            cap == (page_size - LEAF_HEADER_LEN) as u64,
            u == used_len as usize <= psize,
            u <= buf.len() <= u32::MAX,
            buf@ == old(buf)@,
            inline_layout_valid(buf@.subrange(0, u as int)),
            cnt as int == le_u16(buf@.subrange(0, u as int), 2),
            4 + n * 6 <= u,
            found ==> idx < cnt,
            !found ==> idx <= cnt,
            acc_pay as int == spec_vinline_sum(old(buf)@.subrange(0, u as int), idx as int, found, entry_len as int, k as int),
            total_pay as int == spec_vinline_sum(old(buf)@.subrange(0, u as int), idx as int, found, entry_len as int, m as int),
            acc_pay <= total_pay,
            total_pay <= (m as u64) * (psize as u64),
            best_found ==> {
                let lp = spec_vinline_sum(old(buf)@.subrange(0, u as int), idx as int, found, entry_len as int, best_mid as int);
                &&& 1 <= best_mid && best_mid < m
                &&& LEAF_HEADER_LEN as int + best_mid * (LEAF_SLOT_LEN as int) + lp <= psize as int
                &&& LEAF_HEADER_LEN as int + (m - best_mid) * (LEAF_SLOT_LEN as int) + (total_pay as int - lp) <= psize as int
                &&& best_mid * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize
                &&& (m - best_mid) * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize
            },
        decreases (m - 1) - k,
    {
        let elen: u64 = if k == idx as usize {
            entry_len as u64
        } else if found || k < idx as usize {
            proof {
                assert((k + 1) * 6 <= n * 6) by(nonlinear_arith) requires k < n;
            }
            let (_, kl, vl) = read_inline_slot(slice_range(buf, 0, u), k);
            (kl as u64) + (vl as u64)
        } else {
            proof {
                assert(k * 6 <= n * 6) by(nonlinear_arith) requires k <= n;
            }
            let (_, kl, vl) = read_inline_slot(slice_range(buf, 0, u), k - 1);
            (kl as u64) + (vl as u64)
        };
        proof {
            lemma_vinline_sum_mono(old(buf)@.subrange(0, u as int), n as int, idx as int, found, entry_len as int, k as int + 1, m as int);
        }
        acc_pay += elen;
        let mid = k + 1;
        proof {
            assert((m as u64) * (psize as u64) <= 65536u64 * 65535u64
                && (mid as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64
                && ((m - mid) as u64) * (LEAF_SLOT_LEN as u64) <= 65536u64 * 6u64)
                by(nonlinear_arith)
                requires 1 <= mid < m, m <= 65536, psize <= 65535, LEAF_SLOT_LEN == 6;
        }
        let left_mass = (mid as u64) * (LEAF_SLOT_LEN as u64) + acc_pay;
        let right_mass = ((m - mid) as u64) * (LEAF_SLOT_LEN as u64) + (total_pay - acc_pay);
        if left_mass <= cap && right_mass <= cap {
            proof {
                assert((mid as u64) * (LEAF_SLOT_LEN as u64) <= left_mass);
                assert(((m - mid) as u64) * (LEAF_SLOT_LEN as u64) <= right_mass);
                assert(mid * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize);
                assert((m - mid) * (LEAF_SLOT_LEN as usize) <= (page_size - LEAF_HEADER_LEN) as usize);
            }
            #[allow(clippy::manual_abs_diff)]
            let diff = if left_mass >= half_mass { left_mass - half_mass } else { half_mass - left_mass };
            if !best_found || diff < best_diff {
                best_found = true;
                best_mid = mid;
                best_diff = diff;
            }
        }
        k += 1;
    }

    if !best_found {
        return Err(Error::new(ErrorKind::PageCapacity, 0));
    }

    let sep_klen: usize = if best_mid == idx as usize {
        klen
    } else if found || best_mid < idx as usize {
        read_inline_slot(slice_range(buf, 0, u), best_mid).1 as usize
    } else {
        read_inline_slot(slice_range(buf, 0, u), best_mid - 1).1 as usize
    };
    if (INTERNAL_HEADER_LEN as usize) + (INTERNAL_SLOT_LEN as usize) + sep_klen > psize {
        return Err(Error::new(ErrorKind::PageCapacity, 0));
    }

    let new_used_usize = (PAGED_HEADER_LEN as usize) + 3 * psize;
    if new_used_usize > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, 0));
    }

    // All preflight checks passed! Write Page 1 (`16 + psize`) and Page 2 (`16 + 2*psize`)
    // while inline-root mode at `[0..u]` (`u <= psize < 16 + psize`) stays untouched.
    let p0_base = PAGED_HEADER_LEN as usize;
    let p1_base = p0_base + psize;
    let p2_base = p1_base + psize;

    let _ = populate_promoted_leaf(
        buf, u, p1_base, page_size, 2, 0, best_mid, Ghost(n), idx, found, key, val,
    );

    let right_n = m - best_mid;
    let (sep_off_p2, sep_kl_p2) = populate_promoted_leaf(
        buf, u, p2_base, page_size, NO_PAGE, best_mid, right_n, Ghost(n), idx, found, key, val,
    );

    let sep_ref = KeyRef::in_buf((p2_base + sep_off_p2 as usize) as u32, sep_kl_p2);
    exec_create_new_root(buf, 0, 1, page_size, 1, 2, sep_ref, key, Ghost(3u32));

    buf[0] = 1;
    buf[1] = 0;
    write_u16_le(buf, 2, page_size);
    write_u32_le(buf, 4, m as u32);
    write_u32_le(buf, 8, 3);
    write_u32_le(buf, 12, 0);

    Ok(new_used_usize as u32)
}

/// Ancestor internal-page preflight invariant used by `upsert`.
pub open spec fn ancestor_page_valid(
    buf: Seq<u8>,
    pid: u32,
    nk: u16,
    mo: u16,
    tb: u16,
    page_size: u16,
    level: u8,
    page_count: u32,
) -> bool {
    let pb = PAGED_HEADER_LEN as int + pid as int * page_size as int;
    let pg = buf.subrange(pb, pb + page_size as int);
    let dir_end = INTERNAL_HEADER_LEN as int + nk as int * INTERNAL_SLOT_LEN as int;
    &&& pid < page_count
    &&& level >= 1
    &&& internal_header_valid(pg, page_size, level, page_count)
    &&& nk as int == le_u16(pg, 2)
    &&& dir_end <= mo as int <= page_size as int
    &&& tb as int == spec_sum_slot_totals(pg, nk as int, false)
    &&& tb as int <= page_size as int - mo as int
    &&& page_slots_in_bounds(pg, nk as int, mo as int, page_size as int, false)
    &&& internal_children_in_bounds(pg, nk as int, page_count)
    &&& page_slots_non_overlapping(pg, nk as int, false)
}

/// Preflighted internal-page split validity for level index `k`.
spec fn internal_split_valid(
    buf: Seq<u8>,
    pid: u32,
    nk: u16,
    ins: u16,
    piv: u16,
    sep_len: u16,
    page_size: u16,
) -> bool {
    let pb = PAGED_HEADER_LEN as int + pid as int * page_size as int;
    let pg = buf.subrange(pb, pb + page_size as int);
    &&& nk >= 2
    &&& ins <= nk
    &&& 1 <= piv && piv <= nk - 1
    &&& INTERNAL_HEADER_LEN as int + (piv as int) * (INTERNAL_SLOT_LEN as int)
        + spec_vint_sum(pg, ins as int, sep_len as int, piv as int) <= page_size as int
    &&& INTERNAL_HEADER_LEN as int + (nk as int - piv as int) * (INTERNAL_SLOT_LEN as int)
        + (spec_vint_sum(pg, ins as int, sep_len as int, nk as int + 1)
            - spec_vint_sum(pg, ins as int, sep_len as int, piv as int + 1)) <= page_size as int
}

/// KeyRef validity and disjointness from ancestor pages `path[0..limit]`.
spec fn key_ref_disjoint_above(
    kref: KeyRef,
    path: [u32; 5],
    limit: int,
    page_size: u16,
    u: int,
    key_len: int,
) -> bool {
    &&& kref.len as int <= page_size as int
    &&& (kref.is_input ==> kref.len as int == key_len)
    &&& (!kref.is_input ==> (kref.start as int) + (kref.len as int) <= u)
    &&& (!kref.is_input ==> forall|a: int| 0 <= a < limit ==> {
        let ab = PAGED_HEADER_LEN as int + #[trigger] path[a] as int * page_size as int;
        (kref.start as int) + (kref.len as int) <= ab || ab + page_size as int <= kref.start as int
    })
}

/// Executes a preflighted multi-level paged B+tree split strictly top-down
/// (creating a new root or inserting into the non-splitting ancestor, then
/// splitting internal pages top-down, then splitting the leaf and updating the header).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
fn exec_mode1_splits(
    buf: &mut [u8],
    Ghost(used_len): Ghost<u32>,
    height: u8,
    hdr_count: u32,
    page_count: u32,
    root_page: u32,
    page_size: u16,
    path: [u32; 5],
    Ghost(int_n_keys): Ghost<[u16; 4]>,
    int_min_off: [u16; 4],
    Ghost(int_total_bytes): Ghost<[u16; 4]>,
    int_ins_idx: [u16; 4],
    int_piv: [u16; 4],
    promoted: [KeyRef; 5],
    top_split: usize,
    root_split: bool,
    new_page_count: u32,
    Ghost(new_used_len): Ghost<u32>,
    slot_idx: u16,
    found: bool,
    leaf_mid: u16,
    key: &[u8],
    val: &[u8],
)
    requires
        1 <= height <= MAX_TREE_HEIGHT,
        page_size >= MIN_PAGE_SIZE,
        1 <= page_count < new_page_count,
        new_used_len as usize <= old(buf).len() <= u32::MAX,
        PAGED_HEADER_LEN as int + page_count as int * page_size as int == used_len as int,
        PAGED_HEADER_LEN as int + new_page_count as int * page_size as int == new_used_len as int,
        top_split <= height as usize,
        root_split ==> (top_split == 0 && height < MAX_TREE_HEIGHT
            && INTERNAL_HEADER_LEN as int + INTERNAL_SLOT_LEN as int + promoted[0].len as int <= page_size as int),
        !root_split ==> (top_split >= 1
            && int_ins_idx[top_split as int - 1] <= int_n_keys[top_split as int - 1]
            && INTERNAL_HEADER_LEN as int + (int_n_keys[top_split as int - 1] as int + 1) * INTERNAL_SLOT_LEN as int
                + int_total_bytes[top_split as int - 1] as int
                + promoted[top_split as int].len as int <= page_size as int),
        new_page_count == page_count + ((height as usize - top_split + 1) as u32) + (if root_split { 1u32 } else { 0u32 }),
        !found ==> hdr_count < u32::MAX,
        key.len() + val.len() + LEAF_SLOT_LEN as usize <= (page_size - LEAF_HEADER_LEN) as usize,
        forall|k: int| 0 <= k < height as int ==> #[trigger] ancestor_page_valid(
            old(buf)@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
            page_size, (height as int - k) as u8, page_count,
        ),
        path[height as int] < page_count,
        ({
            let lb = PAGED_HEADER_LEN as int + path[height as int] as int * page_size as int;
            let pg = old(buf)@.subrange(lb, lb + page_size as int);
            let n = le_u16(pg, 2);
            let m = n + (if found { 0int } else { 1int });
            let entry_len = key.len() + val.len();
            let total_v = spec_vleaf_sum(pg, slot_idx as int, found, entry_len as int, m);
            let left_v = spec_vleaf_sum(pg, slot_idx as int, found, entry_len as int, leaf_mid as int);
            &&& leaf_header_valid(pg, page_size)
            &&& page_slots_in_bounds(pg, n, le_u16(pg, 6), page_size as int, true)
            &&& page_slots_non_overlapping(pg, n, true)
            &&& (found ==> slot_idx < n)
            &&& (!found ==> slot_idx <= n)
            &&& 1 <= leaf_mid as int && (leaf_mid as int) < m
            &&& LEAF_HEADER_LEN as int + (leaf_mid as int) * (LEAF_SLOT_LEN as int) + left_v <= page_size as int
            &&& LEAF_HEADER_LEN as int + (m - leaf_mid as int) * (LEAF_SLOT_LEN as int) + (total_v - left_v) <= page_size as int
        }),
        forall|a: int, b: int| 0 <= a < b <= height as int ==> path[a] != path[b],
        forall|k: int| top_split <= k <= height as int ==> #[trigger] key_ref_disjoint_above(
            promoted[k], path, k, page_size, used_len as int, key.len() as int,
        ),
        forall|k: int| top_split <= k < height as int ==> #[trigger] internal_split_valid(
            old(buf)@, path[k], int_n_keys[k], int_ins_idx[k], int_piv[k], promoted[k + 1].len, page_size,
        ),
    ensures
        final(buf).len() == old(buf).len(),
    no_unwind
{
    let h = height as usize;
    let ghost u = used_len as usize;
    let leaf_id = path[h];
    let ghost lbase = PAGED_HEADER_LEN as int + leaf_id as int * page_size as int;
    proof {
        assert(u <= new_used_len as usize) by(nonlinear_arith)
            requires u == PAGED_HEADER_LEN as int + page_count as int * page_size as int,
                new_used_len as int == PAGED_HEADER_LEN as int + new_page_count as int * page_size as int,
                page_count < new_page_count, page_size >= MIN_PAGE_SIZE;
    }

    let mut new_right_id: [u32; 5] = [0, 0, 0, 0, 0];
    let mut assign_d: usize = top_split;
    while assign_d <= h
        invariant
            top_split <= assign_d <= h + 1,
            h == height as usize <= MAX_TREE_HEIGHT as usize,
            new_page_count == page_count + ((h - top_split + 1) as u32) + (if root_split { 1u32 } else { 0u32 }),
            forall|k: int| top_split <= k < assign_d ==>
                #[trigger] new_right_id[k] == page_count + (k - top_split) as u32
                    && page_count <= new_right_id[k] < new_page_count,
        decreases (h + 1) - assign_d,
    {
        new_right_id[assign_d] = page_count + ((assign_d - top_split) as u32);
        assign_d += 1;
    }

    let new_height: u8 = if root_split { height + 1 } else { height };
    let new_root_page: u32 = if root_split {
        page_count + ((h - top_split + 1) as u32)
    } else {
        root_page
    };

    if root_split {
        proof {
            assert(key_ref_disjoint_above(promoted[0], path, 0, page_size, u as int, key.len() as int));
            if !promoted[0].is_input {
                let rb = PAGED_HEADER_LEN as int + new_root_page as int * page_size as int;
                assert(u <= rb) by(nonlinear_arith)
                    requires u == PAGED_HEADER_LEN as int + page_count as int * page_size as int,
                        rb == PAGED_HEADER_LEN as int + new_root_page as int * page_size as int,
                        page_count <= new_root_page, page_size >= MIN_PAGE_SIZE;
            }
        }
        exec_create_new_root(
            buf, new_root_page, new_height, page_size,
            path[0], new_right_id[0], promoted[0], key, Ghost(new_page_count),
        );
    } else {
        let parent_d = top_split - 1;
        proof {
            assert(ancestor_page_valid(
                old(buf)@, path[parent_d as int], int_n_keys[parent_d as int],
                int_min_off[parent_d as int], int_total_bytes[parent_d as int],
                page_size, (height as int - parent_d as int) as u8, page_count,
            ));
            assert(key_ref_disjoint_above(promoted[top_split as int], path, top_split as int, page_size, u as int, key.len() as int));
        }
        exec_insert_internal(
            buf, path[parent_d], page_size, int_ins_idx[parent_d], int_min_off[parent_d],
            promoted[top_split], new_right_id[top_split], key,
            Ghost((height - parent_d as u8) as u8), Ghost(page_count), Ghost(new_page_count),
        );
    }

    proof {
        assert forall|k: int| top_split <= k <= h implies {
            let pb = PAGED_HEADER_LEN as int + #[trigger] path[k] as int * page_size as int;
            buf@.subrange(pb, pb + page_size as int)
                == old(buf)@.subrange(pb, pb + page_size as int)
        } by {
            let pb = PAGED_HEADER_LEN as int + path[k] as int * page_size as int;
            let ps = page_size as int;
            if k < h as int {
                assert(ancestor_page_valid(
                    old(buf)@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
                    page_size, (height as int - k) as u8, page_count,
                ));
            }
            assert(pb + ps <= u) by(nonlinear_arith)
                requires pb == PAGED_HEADER_LEN as int + path[k] as int * ps,
                    u == PAGED_HEADER_LEN as int + page_count as int * ps,
                    path[k] < page_count, ps >= MIN_PAGE_SIZE;
            if root_split {
                let rb = PAGED_HEADER_LEN as int + new_root_page as int * ps;
                assert(pb + ps <= rb) by(nonlinear_arith)
                    requires pb == PAGED_HEADER_LEN as int + path[k] as int * ps,
                        rb == PAGED_HEADER_LEN as int + new_root_page as int * ps,
                        path[k] < page_count <= new_root_page, ps >= MIN_PAGE_SIZE;
            } else {
                let pd = top_split as int - 1;
                let cb = PAGED_HEADER_LEN as int + path[pd] as int * ps;
                assert(path[pd] != path[k]);
                let p1 = path[pd] as int;
                let p2 = path[k] as int;
                if p1 < p2 {
                    assert(cb + ps <= pb) by(nonlinear_arith)
                        requires cb == PAGED_HEADER_LEN as int + p1 * ps,
                            pb == PAGED_HEADER_LEN as int + p2 * ps, p1 < p2, ps >= MIN_PAGE_SIZE;
                } else {
                    assert(pb + ps <= cb) by(nonlinear_arith)
                        requires cb == PAGED_HEADER_LEN as int + p1 * ps,
                            pb == PAGED_HEADER_LEN as int + p2 * ps, p2 < p1, ps >= MIN_PAGE_SIZE;
                }
            }
            assert(buf@.subrange(pb, pb + ps) =~= old(buf)@.subrange(pb, pb + ps));
        }
        assert forall|k: int| top_split < k <= h && !promoted[k].is_input implies
            buf@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
                == old(buf)@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
        by {
            assert(key_ref_disjoint_above(promoted[k], path, k, page_size, u as int, key.len() as int));
            if root_split {
                let rb = PAGED_HEADER_LEN as int + new_root_page as int * page_size as int;
                assert(u <= rb) by(nonlinear_arith)
                    requires u == PAGED_HEADER_LEN as int + page_count as int * page_size as int,
                        rb == PAGED_HEADER_LEN as int + new_root_page as int * page_size as int,
                        page_count <= new_root_page, page_size >= MIN_PAGE_SIZE;
            }
            assert(buf@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
                =~= old(buf)@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int));
        }
    }

    let mut exec_d: usize = top_split;
    while exec_d < h
        invariant
            top_split <= exec_d <= h,
            1 <= h <= MAX_TREE_HEIGHT as usize,
            h == height as usize,
            page_size >= MIN_PAGE_SIZE,
            1 <= page_count < new_page_count,
            buf.len() == old(buf).len(),
            u <= new_used_len as usize <= buf.len() <= u32::MAX,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == u,
            PAGED_HEADER_LEN as int + new_page_count as int * page_size as int == new_used_len as int,
            forall|k: int| exec_d <= k <= h ==> {
                let pb = PAGED_HEADER_LEN as int + #[trigger] path[k] as int * page_size as int;
                buf@.subrange(pb, pb + page_size as int)
                    == old(buf)@.subrange(pb, pb + page_size as int)
            },
            forall|k: int| exec_d < k <= h ==> #[trigger] key_ref_disjoint_above(
                promoted[k], path, k, page_size, u as int, key.len() as int,
            ),
            forall|k: int| exec_d < k <= h && !promoted[k].is_input ==>
                buf@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
                    == old(buf)@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int),
            forall|k: int| top_split <= k <= h ==>
                page_count <= #[trigger] new_right_id[k] < new_page_count,
            forall|k: int| top_split <= k < h ==> #[trigger] internal_split_valid(
                old(buf)@, path[k], int_n_keys[k], int_ins_idx[k], int_piv[k], promoted[k + 1].len, page_size,
            ),
            forall|k: int| 0 <= k < h ==> #[trigger] ancestor_page_valid(
                old(buf)@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
                page_size, (height as int - k) as u8, page_count,
            ),
            path[h as int] < page_count,
            forall|a: int, b: int| 0 <= a < b <= h ==> path[a] != path[b],
        decreases h - exec_d,
    {
        let level = height - exec_d as u8;
        proof {
            assert(ancestor_page_valid(
                old(buf)@, path[exec_d as int], int_n_keys[exec_d as int],
                int_min_off[exec_d as int], int_total_bytes[exec_d as int],
                page_size, level, page_count,
            ));
            assert(internal_split_valid(
                old(buf)@, path[exec_d as int], int_n_keys[exec_d as int],
                int_ins_idx[exec_d as int], int_piv[exec_d as int], promoted[exec_d as int + 1].len, page_size,
            ));
            assert(key_ref_disjoint_above(promoted[exec_d as int + 1], path, exec_d as int + 1, page_size, u as int, key.len() as int));
            if !promoted[exec_d as int + 1].is_input {
                let rb = PAGED_HEADER_LEN as int + new_right_id[exec_d as int] as int * page_size as int;
                assert(u <= rb) by(nonlinear_arith)
                    requires u == PAGED_HEADER_LEN as int + page_count as int * page_size as int,
                        rb == PAGED_HEADER_LEN as int + new_right_id[exec_d as int] as int * page_size as int,
                        page_count <= new_right_id[exec_d as int], page_size >= MIN_PAGE_SIZE;
            }
        }
        exec_split_internal(
            buf,
            path[exec_d],
            new_right_id[exec_d],
            level,
            page_size,
            int_ins_idx[exec_d],
            int_piv[exec_d],
            Ghost(int_min_off[exec_d as int]),
            promoted[exec_d + 1],
            new_right_id[exec_d + 1],
            key,
            Ghost(page_count),
            Ghost(new_page_count),
        );
        proof {
            let cb = PAGED_HEADER_LEN as int + path[exec_d as int] as int * page_size as int;
            let rb = PAGED_HEADER_LEN as int + new_right_id[exec_d as int] as int * page_size as int;
            assert forall|k: int| exec_d + 1 <= k <= h implies {
                let pb = PAGED_HEADER_LEN as int + #[trigger] path[k] as int * page_size as int;
                buf@.subrange(pb, pb + page_size as int)
                    == old(buf)@.subrange(pb, pb + page_size as int)
            } by {
                let pb = PAGED_HEADER_LEN as int + path[k] as int * page_size as int;
                assert(path[k] != path[exec_d as int]);
                if k < h as int {
                    assert(ancestor_page_valid(
                        old(buf)@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
                        page_size, (height as int - k) as u8, page_count,
                    ));
                }
                assert(path[k] < page_count <= new_right_id[exec_d as int]);
                let ps = page_size as int;
                let pk = path[k] as int;
                let pe = path[exec_d as int] as int;
                let pr = new_right_id[exec_d as int] as int;
                assert(pb + ps <= u && pb + ps <= rb) by(nonlinear_arith)
                    requires pb == PAGED_HEADER_LEN as int + pk * ps,
                        u == PAGED_HEADER_LEN as int + page_count as int * ps,
                        rb == PAGED_HEADER_LEN as int + pr * ps, pk < page_count <= pr, ps >= MIN_PAGE_SIZE;
                if pk < pe {
                    assert(pb + ps <= cb) by(nonlinear_arith)
                        requires pb == PAGED_HEADER_LEN as int + pk * ps,
                            cb == PAGED_HEADER_LEN as int + pe * ps, pk < pe, ps >= MIN_PAGE_SIZE;
                } else {
                    assert(cb + ps <= pb) by(nonlinear_arith)
                        requires pb == PAGED_HEADER_LEN as int + pk * ps,
                            cb == PAGED_HEADER_LEN as int + pe * ps, pe < pk, ps >= MIN_PAGE_SIZE;
                }
                assert(buf@.subrange(pb, pb + ps) =~= old(buf)@.subrange(pb, pb + ps));
            }
            assert forall|k: int| exec_d + 1 < k <= h && !promoted[k].is_input implies
                buf@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
                    == old(buf)@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
            by {
                assert(key_ref_disjoint_above(promoted[k], path, k, page_size, u as int, key.len() as int));
                assert((promoted[k].start as int) + (promoted[k].len as int) <= cb || cb + page_size as int <= promoted[k].start as int);
                assert(u <= rb) by(nonlinear_arith)
                    requires u == PAGED_HEADER_LEN as int + page_count as int * page_size as int,
                        rb == PAGED_HEADER_LEN as int + new_right_id[exec_d as int] as int * page_size as int,
                        page_count <= new_right_id[exec_d as int], page_size >= MIN_PAGE_SIZE;
                assert(buf@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int)
                    =~= old(buf)@.subrange(promoted[k].start as int, promoted[k].start as int + promoted[k].len as int));
            }
        }
        exec_d += 1;
    }

    proof {
        assert(buf@.subrange(lbase as int, lbase as int + page_size as int)
            == old(buf)@.subrange(lbase as int, lbase as int + page_size as int));
    }
    exec_split_leaf(
        buf, leaf_id, new_right_id[h], page_size,
        slot_idx, found, leaf_mid, key, val, Ghost(new_page_count),
    );

    buf[0] = new_height;
    if !found {
        write_u32_le(buf, 4, hdr_count + 1);
    }
    write_u32_le(buf, 8, new_page_count);
    write_u32_le(buf, 12, new_root_page);
}

/// Inserts or updates `(key, val)` in a `PagedMap` / `PagedSet`.
///
/// Handles inline-root insert/update, inline-root to paged B+tree promotion when
/// exceeding `page_size`, paged slotted update/insert with automatic
/// compaction fallback, and multi-level leaf/internal/root splits up to
/// `height <= 4`.
///
/// Returns `Ok(new_used_len)`. Zero writes on error: on any `Err` (including
/// `Capacity`, `PageCapacity`, `DepthExceeded`, or corrupt wire bytes), zero
/// bytes of `buf` are modified (`final(buf)@ == old(buf)@`).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn upsert(
    buf: &mut [u8],
    used_len: u32,
    key: &[u8],
    val: &[u8],
    page_size: u16,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap() as usize <= final(buf).len(),
    no_unwind
{
    if buf.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if !is_valid_page_size(page_size) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    if used_len as usize > buf.len() {
        return Err(Error::new(ErrorKind::Truncated, used_len));
    }
    if used_len < INLINE_HEADER_LEN {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }

    let cap = (page_size - LEAF_HEADER_LEN) as usize;
    if key.len() > cap || val.len() > cap - key.len() || key.len() + val.len() + (LEAF_SLOT_LEN as usize) > cap {
        return Err(Error::new(ErrorKind::PageCapacity, Error::NO_OFFSET));
    }
    let entry_len = key.len() + val.len();

    let height = buf[0];
    let flags = buf[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }

    let u = used_len as usize;
    if height == 0 {
        let cnt = tri!(verify_inline_root(slice_range(buf, 0, u), false));
        let (idx, found) = inline_search(slice_range(buf, 0, u), cnt, key);
        let new_inline_len: usize = if found {
            let (_, _, ovl) = read_inline_slot(slice_range(buf, 0, u), idx as usize);
            u - (ovl as usize) + val.len()
        } else {
            u + (LEAF_SLOT_LEN as usize) + entry_len
        };
        let max_inline = (page_size as usize) - 8;
        if new_inline_len <= max_inline && (found || cnt < u16::MAX) {
            if new_inline_len > buf.len() {
                return Err(Error::new(ErrorKind::Capacity, 0));
            }
            return Ok(inline_upsert_in_place(buf, used_len, cnt, idx, found, key, val));
        }
        if u > page_size as usize {
            return Err(Error::new(ErrorKind::PageCapacity, 0));
        }
        return promote_inline_and_upsert(buf, used_len, cnt, idx, found, key, val, page_size);
    }

    let (height, hdr_psize, hdr_count, page_count, root_page) = tri!(parse_paged_header(slice_range(buf, 0, u)));
    if hdr_psize != page_size {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }

    let h = height as usize;
    let mut path: [u32; 5] = [0, 0, 0, 0, 0];
    let mut int_n_keys: [u16; 4] = [0, 0, 0, 0];
    let mut int_min_off: [u16; 4] = [0, 0, 0, 0];
    let mut int_total_bytes: [u16; 4] = [0, 0, 0, 0];

    let mut cur_page: u32 = root_page;
    let mut has_lo: bool = false;
    let mut lo_start: usize = 0;
    let mut lo_end: usize = 0;
    let mut has_hi: bool = false;
    let mut hi_start: usize = 0;
    let mut hi_end: usize = 0;

    let mut d: usize = 0;
    while d < h
        invariant
            d <= h,
            1 <= h <= MAX_TREE_HEIGHT as usize,
            h == height as usize,
            page_size >= MIN_PAGE_SIZE,
            page_count >= 1,
            cur_page < page_count,
            u == used_len as usize <= buf.len() <= u32::MAX,
            buf@ == old(buf)@,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == u,
            has_lo ==> lo_start <= lo_end <= u,
            has_hi ==> hi_start <= hi_end <= u,
            forall|k: int| 0 <= k < d ==> #[trigger] ancestor_page_valid(
                buf@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
                page_size, (height as int - k) as u8, page_count,
            ),
            forall|a: int, b: int| 0 <= a < b < d ==> path[a] != path[b],
        decreases h - d,
    {
        path[d] = cur_page;
        let expected_level = height - d as u8;
        let pbase = page_offset(cur_page, page_size, Ghost(page_count), Ghost(u as int));
        let (nk, mo, tb) = tri!(verify_internal_page_full(
            slice_range(buf, 0, u), pbase, page_size, expected_level, page_count, false,
            has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
        ));
        int_n_keys[d] = nk;
        int_min_off[d] = mo;
        int_total_bytes[d] = tb;

        proof {
            // Distinct levels (`height - a != height - d`) guarantee `path[a] != path[d]`!
            assert forall|a: int| 0 <= a < d implies path[a] != path[d as int] by {
                assert(ancestor_page_valid(buf@, path[a], int_n_keys[a], int_min_off[a], int_total_bytes[a], page_size, (height as int - a) as u8, page_count));
                if path[a] == path[d as int] {
                    let pb = PAGED_HEADER_LEN as int + path[a] as int * page_size as int;
                    assert(buf@[pb + 1] == (height as int - a) as u8);
                    assert(buf@[pb + 1] == expected_level);
                }
            }
        }

        let page = slice_range(buf, pbase, pbase + page_size as usize);
        proof {
            assert(page@ =~= buf@.subrange(0, u as int).subrange(pbase as int, pbase as int + page_size as int));
        }
        let lo = internal_route(
            page, Ghost(page_size), nk, key,
            Ghost(expected_level), Ghost(page_count), Ghost(mo),
        );
        if lo == 0 {
            let (koff, klen, _) = read_internal_slot(page, 0);
            has_hi = true;
            hi_start = pbase + koff as usize;
            hi_end = hi_start + klen as usize;
            cur_page = read_contained_word(page, 4);
        } else {
            let (lkoff, lklen, rchild) = read_internal_slot(page, lo - 1);
            has_lo = true;
            lo_start = pbase + lkoff as usize;
            lo_end = lo_start + lklen as usize;
            if lo < nk as usize {
                let (rkoff, rklen, _) = read_internal_slot(page, lo);
                has_hi = true;
                hi_start = pbase + rkoff as usize;
                hi_end = hi_start + rklen as usize;
            }
            cur_page = rchild;
        }
        d += 1;
    }

    path[h] = cur_page;
    let leaf_id = cur_page;
    let lbase = page_offset(leaf_id, page_size, Ghost(page_count), Ghost(u as int));
    let (leaf_n, leaf_free_lo, leaf_total_pay, _next_leaf) = tri!(verify_leaf_page_in_tree(
        slice_range(buf, 0, u), lbase, page_size, page_count, false,
        has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
    ));

    proof {
        // Leaf has `level == 0`, internal ancestors have `level >= 1`, so all `path[0..=h]` are distinct!
        assert forall|a: int| 0 <= a < h implies path[a] != path[h as int] by {
            assert(ancestor_page_valid(buf@, path[a], int_n_keys[a], int_min_off[a], int_total_bytes[a], page_size, (height as int - a) as u8, page_count));
            if path[a] == path[h as int] {
                let pb = PAGED_HEADER_LEN as int + path[a] as int * page_size as int;
                assert(buf@[pb + 1] == (height as int - a) as u8);
                assert(buf@[pb + 1] == 0u8);
            }
        }
    }

    let lpage = slice_range(buf, lbase, lbase + page_size as usize);
    proof {
        assert(lpage@ =~= buf@.subrange(0, u as int).subrange(lbase as int, lbase as int + page_size as int));
    }
    let (slot_idx, found) = leaf_search(lpage, Ghost(page_size), leaf_n, key);
    if !found && hdr_count == u32::MAX {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, 4));
    }

    let fits_in_leaf: bool = if found {
        let (_, okl, ovl) = read_leaf_slot(slice_range(buf, lbase, lbase + page_size as usize), slot_idx as usize);
        let old_total = (okl as usize) + (ovl as usize);
        if entry_len <= old_total {
            true
        } else if old_total <= leaf_total_pay as usize {
            (leaf_free_lo as usize) + ((leaf_total_pay as usize) - old_total) + entry_len <= page_size as usize
        } else {
            false
        }
    } else {
        (leaf_free_lo as usize) + (LEAF_SLOT_LEN as usize) + (leaf_total_pay as usize) + entry_len
            <= page_size as usize
    };

    if fits_in_leaf {
        {
            let (_, tail) = buf.split_at_mut(lbase);
            let (lpage_mut, _) = tail.split_at_mut(page_size as usize);
            proof {
                assert(lpage_mut@ =~= old(buf)@.subrange(lbase as int, lbase as int + page_size as int));
            }
            exec_leaf_upsert_no_split(lpage_mut, page_size, slot_idx, found, key, val);
        }
        if !found {
            write_u32_le(buf, 4, hdr_count + 1);
        }
        return Ok(used_len);
    }

    // Read-only split preflight.
    let leaf_mid = match leaf_find_split(
        slice_range(buf, lbase, lbase + page_size as usize),
        page_size, leaf_n, slot_idx, found, entry_len as u16,
    ) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::PageCapacity, lbase as u32)),
    };

    let mut promoted: [KeyRef; 5] = [
        KeyRef::input(0), KeyRef::input(0), KeyRef::input(0), KeyRef::input(0), KeyRef::input(0),
    ];
    let leaf_sep: KeyRef = if leaf_mid == slot_idx {
        KeyRef::input(key.len() as u16)
    } else {
        let orig_i = if found || leaf_mid < slot_idx { leaf_mid as usize } else { (leaf_mid - 1) as usize };
        let (off, kl, _) = read_leaf_slot(slice_range(buf, lbase, lbase + page_size as usize), orig_i);
        KeyRef::in_buf((lbase + off as usize) as u32, kl)
    };
    promoted[h] = leaf_sep;

    proof {
        // `leaf_sep` lives inside `path[h]` (or `key`), disjoint from `path[0..h]`.
        assert(key_ref_disjoint_above(leaf_sep, path, h as int, page_size, u as int, key.len() as int)) by {
            if !leaf_sep.is_input {
                assert forall|a: int| 0 <= a < h implies {
                    let ab = PAGED_HEADER_LEN as int + #[trigger] path[a] as int * page_size as int;
                    (leaf_sep.start as int) + (leaf_sep.len as int) <= ab || ab + page_size as int <= leaf_sep.start as int
                } by {
                    assert(path[a] != path[h as int]);
                    let pa = path[a] as int;
                    let ph = path[h as int] as int;
                    let ps = page_size as int;
                    if pa < ph {
                        assert(pa * ps + ps <= ph * ps) by(nonlinear_arith) requires pa < ph, ps >= MIN_PAGE_SIZE;
                    } else {
                        assert(ph * ps + ps <= pa * ps) by(nonlinear_arith) requires ph < pa, ps >= MIN_PAGE_SIZE;
                    }
                }
            }
        }
    }

    let mut int_ins_idx: [u16; 4] = [0, 0, 0, 0];
    let mut int_piv: [u16; 4] = [0, 0, 0, 0];
    let mut top_split: usize = h;
    let mut root_split: bool = false;
    let mut new_pages: u32 = 1;

    let mut cur_sep = leaf_sep;
    let mut lvl_idx: usize = h;
    let mut parent_absorbed: bool = false;
    while lvl_idx > 0
        invariant_except_break
            1 <= lvl_idx <= h <= MAX_TREE_HEIGHT as usize,
            top_split == lvl_idx,
            !root_split,
            !parent_absorbed,
            new_pages == (h - lvl_idx + 1) as u32,
            key_ref_disjoint_above(cur_sep, path, lvl_idx as int, page_size, u as int, key.len() as int),
            cur_sep == promoted[lvl_idx as int],
        invariant
            1 <= h <= MAX_TREE_HEIGHT as usize,
            h == height as usize,
            top_split <= h,
            page_size >= MIN_PAGE_SIZE,
            page_count >= 1,
            u == used_len as usize <= buf.len() <= u32::MAX,
            buf@ == old(buf)@,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == u,
            forall|k: int| 0 <= k < h ==> #[trigger] ancestor_page_valid(
                buf@, path[k], int_n_keys[k], int_min_off[k], int_total_bytes[k],
                page_size, (height as int - k) as u8, page_count,
            ),
            forall|a: int, b: int| 0 <= a < b <= h ==> path[a] != path[b],
            forall|k: int| top_split <= k <= h ==> #[trigger] key_ref_disjoint_above(
                promoted[k], path, k, page_size, u as int, key.len() as int,
            ),
            forall|k: int| top_split <= k < h ==> #[trigger] internal_split_valid(
                buf@, path[k], int_n_keys[k], int_ins_idx[k], int_piv[k], promoted[k + 1].len, page_size,
            ),
        ensures
            new_pages == (h - top_split + 1) as u32 + (if root_split { 1u32 } else { 0u32 }),
            root_split || parent_absorbed,
            root_split ==> top_split == 0,
            !root_split ==> (top_split >= 1
                && int_ins_idx[top_split as int - 1] <= int_n_keys[top_split as int - 1]
                && INTERNAL_HEADER_LEN as int
                    + (int_n_keys[top_split as int - 1] as int + 1) * (INTERNAL_SLOT_LEN as int)
                    + int_total_bytes[top_split as int - 1] as int
                    + promoted[top_split as int].len as int <= page_size as int),
        decreases lvl_idx,
    {
        let p_idx = lvl_idx - 1;
        proof {
            assert(ancestor_page_valid(
                buf@, path[p_idx as int], int_n_keys[p_idx as int],
                int_min_off[p_idx as int], int_total_bytes[p_idx as int],
                page_size, (height as int - p_idx as int) as u8, page_count,
            ));
        }
        let pid = path[p_idx];
        let pbase = page_offset(pid, page_size, Ghost(page_count), Ghost(u as int));
        let nk = int_n_keys[p_idx];
        let ghost mo = int_min_off[p_idx as int];
        let tb = int_total_bytes[p_idx];
        let ghost exp_lvl = (height - p_idx as u8) as u8;

        let region_slice = slice_range(buf, 0, u);
        proof {
            assert(region_slice@.subrange(pbase as int, pbase as int + page_size as int)
                =~= buf@.subrange(pbase as int, pbase as int + page_size as int));
        }
        let ins_res = internal_find_insert_pos(
            region_slice, pbase, page_size, nk, cur_sep, key,
            Ghost(exp_lvl), Ghost(page_count), Ghost(mo),
        );
        let ins = tri!(ins_res);
        int_ins_idx[p_idx] = ins;

        let needed_dir = (INTERNAL_HEADER_LEN as usize) + ((nk as usize) + 1) * (INTERNAL_SLOT_LEN as usize);
        let needed_total = needed_dir + (tb as usize) + (cur_sep.len as usize);
        if needed_total <= page_size as usize {
            parent_absorbed = true;
            break;
        }

        if nk < 2 {
            return Err(Error::new(ErrorKind::PageCapacity, pbase as u32));
        }
        let piv = match internal_find_split(
            slice_range(buf, pbase, pbase + page_size as usize),
            page_size, nk, ins, cur_sep.len,
            Ghost(exp_lvl), Ghost(page_count), Ghost(mo),
        ) {
            Some(v) => v,
            None => return Err(Error::new(ErrorKind::PageCapacity, pbase as u32)),
        };
        int_piv[p_idx] = piv;

        let next_sep: KeyRef = if piv == ins {
            cur_sep
        } else {
            let orig_i = if piv < ins { piv as usize } else { (piv - 1) as usize };
            let (koff, kl, _) = read_internal_slot(slice_range(buf, pbase, pbase + page_size as usize), orig_i);
            KeyRef::in_buf((pbase + koff as usize) as u32, kl)
        };
        proof {
            assert(key_ref_disjoint_above(next_sep, path, p_idx as int, page_size, u as int, key.len() as int)) by {
                if piv != ins {
                    assert forall|a: int| 0 <= a < p_idx implies {
                        let ab = PAGED_HEADER_LEN as int + #[trigger] path[a] as int * page_size as int;
                        (next_sep.start as int) + (next_sep.len as int) <= ab || ab + page_size as int <= next_sep.start as int
                    } by {
                        assert(path[a] != path[p_idx as int]);
                        let pa = path[a] as int;
                        let pp = path[p_idx as int] as int;
                        let ps = page_size as int;
                        if pa < pp {
                            assert(pa * ps + ps <= pp * ps) by(nonlinear_arith) requires pa < pp, ps >= MIN_PAGE_SIZE;
                        } else {
                            assert(pp * ps + ps <= pa * ps) by(nonlinear_arith) requires pp < pa, ps >= MIN_PAGE_SIZE;
                        }
                    }
                }
            }
        }
        promoted[p_idx] = next_sep;
        cur_sep = next_sep;
        top_split = p_idx;
        new_pages += 1;

        if p_idx == 0 {
            if height >= MAX_TREE_HEIGHT {
                return Err(Error::new(ErrorKind::DepthExceeded, 0));
            }
            if (INTERNAL_HEADER_LEN as usize) + (INTERNAL_SLOT_LEN as usize) + (cur_sep.len as usize) > page_size as usize {
                return Err(Error::new(ErrorKind::PageCapacity, 0));
            }
            root_split = true;
            new_pages += 1;
            break;
        }
        lvl_idx = p_idx;
    }

    let new_page_count = match page_count.checked_add(new_pages) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 8)),
    };
    let new_pages_bytes = match new_page_count.checked_mul(page_size as u32) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 8)),
    };
    let new_used_len = match PAGED_HEADER_LEN.checked_add(new_pages_bytes) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, 8)),
    };
    if new_used_len as usize > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, 0));
    }
    if !root_split && !parent_absorbed {
        return Err(Error::new(ErrorKind::InvalidBoundary, 0));
    }
    if !root_split && (top_split == 0
        || int_ins_idx[top_split - 1] > int_n_keys[top_split - 1]
        || (INTERNAL_HEADER_LEN as usize)
            + ((int_n_keys[top_split - 1] as usize) + 1) * (INTERNAL_SLOT_LEN as usize)
            + (int_total_bytes[top_split - 1] as usize)
            + (promoted[top_split].len as usize) > page_size as usize)
    {
        return Err(Error::new(ErrorKind::PageCapacity, 0));
    }
    if root_split && (top_split != 0 || height >= MAX_TREE_HEIGHT
        || (INTERNAL_HEADER_LEN as usize) + (INTERNAL_SLOT_LEN as usize) + (promoted[0].len as usize) > page_size as usize)
    {
        return Err(Error::new(ErrorKind::DepthExceeded, 0));
    }

    exec_mode1_splits(
        buf, Ghost(used_len), height, hdr_count, page_count, root_page, page_size,
        path, Ghost(int_n_keys), int_min_off, Ghost(int_total_bytes), int_ins_idx, int_piv,
        promoted, top_split, root_split, new_page_count, Ghost(new_used_len),
        slot_idx, found, leaf_mid, key, val,
    );

    Ok(new_used_len)
}

/// Removes `key` from a `PagedMap` / `PagedSet`.
///
/// In inline-root mode, removes the entry in place and shrinks `used_len`. In paged B+tree mode,
/// validates the root-to-leaf path, removes the slot from the leaf page, and
/// decrements the header `count` (preserving `used_len`).
///
/// Returns `Ok((new_used_len, removed))`. Zero writes on error: zero bytes
/// of `buf` are modified on any `Err` (`final(buf)@ == old(buf)@`).
#[inline(never)]
#[verifier::spinoff_prover]
#[verifier::rlimit(60)]
pub fn remove(
    buf: &mut [u8],
    used_len: u32,
    key: &[u8],
    expected_page_size: u16,
) -> (result: Result<(u32, bool)>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() ==> result.unwrap().0 <= used_len,
    no_unwind
{
    if buf.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    if !is_valid_page_size(expected_page_size) {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }
    if used_len as usize > buf.len() {
        return Err(Error::new(ErrorKind::Truncated, used_len));
    }
    if used_len < INLINE_HEADER_LEN {
        return Err(Error::new(ErrorKind::Truncated, 0));
    }

    let height = buf[0];
    let flags = buf[1];
    if flags != 0 {
        return Err(Error::new(ErrorKind::InvalidFlags, 1));
    }

    let u = used_len as usize;
    if height == 0 {
        if u > expected_page_size as usize {
            return Err(Error::new(ErrorKind::InvalidBoundary, 0));
        }
        let cnt = tri!(verify_inline_root(slice_range(buf, 0, u), false));
        let (idx, found) = inline_search(slice_range(buf, 0, u), cnt, key);
        if !found {
            return Ok((used_len, false));
        }
        let new_u = inline_remove_in_place(buf, used_len, cnt, idx);
        return Ok((new_u, true));
    }

    let (height, page_size, hdr_count, page_count, root_page) = tri!(parse_paged_header(slice_range(buf, 0, u)));
    if page_size != expected_page_size {
        return Err(Error::new(ErrorKind::InvalidBoundary, 2));
    }

    let mut cur_page: u32 = root_page;
    let mut expected_level: u8 = height;
    let mut has_lo: bool = false;
    let mut lo_start: usize = 0;
    let mut lo_end: usize = 0;
    let mut has_hi: bool = false;
    let mut hi_start: usize = 0;
    let mut hi_end: usize = 0;

    while expected_level > 0
        invariant
            0 <= expected_level <= height <= MAX_TREE_HEIGHT,
            page_size >= MIN_PAGE_SIZE,
            page_count >= 1,
            cur_page < page_count,
            u == used_len as usize <= buf.len() <= u32::MAX,
            buf@ == old(buf)@,
            PAGED_HEADER_LEN as int + page_count as int * page_size as int == u,
            has_lo ==> lo_start <= lo_end <= u,
            has_hi ==> hi_start <= hi_end <= u,
        decreases expected_level,
    {
        let pbase = page_offset(cur_page, page_size, Ghost(page_count), Ghost(u as int));
        let (nk, _mo, _) = tri!(verify_internal_page_full(
            slice_range(buf, 0, u), pbase, page_size, expected_level, page_count, false,
            has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
        ));
        let ghost mo = _mo;
        let page = slice_range(buf, pbase, pbase + page_size as usize);
        proof {
            assert(page@ =~= buf@.subrange(0, u as int).subrange(pbase as int, pbase as int + page_size as int));
        }
        let lo = internal_route(
            page, Ghost(page_size), nk, key,
            Ghost(expected_level), Ghost(page_count), Ghost(mo),
        );
        if lo == 0 {
            let (koff, klen, _) = read_internal_slot(page, 0);
            has_hi = true;
            hi_start = pbase + koff as usize;
            hi_end = hi_start + klen as usize;
            cur_page = read_contained_word(page, 4);
        } else {
            let (lkoff, lklen, rchild) = read_internal_slot(page, lo - 1);
            has_lo = true;
            lo_start = pbase + lkoff as usize;
            lo_end = lo_start + lklen as usize;
            if lo < nk as usize {
                let (rkoff, rklen, _) = read_internal_slot(page, lo);
                has_hi = true;
                hi_start = pbase + rkoff as usize;
                hi_end = hi_start + rklen as usize;
            }
            cur_page = rchild;
        }
        expected_level -= 1;
    }

    let lbase = page_offset(cur_page, page_size, Ghost(page_count), Ghost(u as int));
    let (leaf_n, leaf_free_lo, _, _) = tri!(verify_leaf_page_in_tree(
        slice_range(buf, 0, u), lbase, page_size, page_count, false,
        has_lo, lo_start, lo_end, has_hi, hi_start, hi_end,
    ));

    let lpage = slice_range(buf, lbase, lbase + page_size as usize);
    proof {
        assert(lpage@ =~= buf@.subrange(0, u as int).subrange(lbase as int, lbase as int + page_size as int));
    }
    let (slot_idx, found) = leaf_search(lpage, Ghost(page_size), leaf_n, key);
    if !found {
        return Ok((used_len, false));
    }
    if hdr_count == 0 {
        return Err(Error::new(ErrorKind::InvalidBoundary, 4));
    }

    let sidx = slot_idx as usize;
    let n = leaf_n as usize;
    proof {
        assert(LEAF_HEADER_LEN as usize + n * LEAF_SLOT_LEN as usize <= page_size as usize);
        assert((sidx + 1) * (LEAF_SLOT_LEN as usize) <= n * (LEAF_SLOT_LEN as usize));
    }
    let src_start = lbase + (LEAF_HEADER_LEN as usize) + (sidx + 1) * (LEAF_SLOT_LEN as usize);
    let src_end = lbase + (LEAF_HEADER_LEN as usize) + n * (LEAF_SLOT_LEN as usize);
    if src_start < src_end {
        move_within_checked(buf, src_start, src_end, src_start - LEAF_SLOT_LEN as usize);
    }
    write_u16_le(buf, lbase + 2, leaf_n - 1);
    write_u16_le(buf, lbase + 4, leaf_free_lo - LEAF_SLOT_LEN);
    write_u32_le(buf, 4, hdr_count - 1);

    Ok((used_len, true))
}

} // verus!
