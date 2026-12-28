//! Verified sorted-map batch mutation primitives (`remove_sorted_fixed_entries`, `merge_sorted_fixed_entries`).

use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
use crate::search::subslice;
#[cfg(verus_only)]
use crate::search::{lex_antisymmetric, lex_irreflexive, lex_less, lex_transitive};
use crate::words::Span;
use core::cmp::Ordering;
use vstd::prelude::*;

pub use crate::search::compare_lex_bytes;

verus! {

/// Exact byte slice of fixed-stride entry `i`.
pub open spec fn entry_slice(bytes: Seq<u8>, stride: int, i: int) -> Seq<u8> {
    bytes.subrange(i * stride, (i + 1) * stride)
}

/// Exact key byte slice of fixed-stride entry `i`.
pub open spec fn entry_key(bytes: Seq<u8>, key_width: int, stride: int, i: int) -> Seq<u8> {
    bytes.subrange(i * stride, i * stride + key_width)
}

/// Pairwise strict ascending lexicographic order over `count` fixed-stride entries.
pub open spec fn entries_sorted(bytes: Seq<u8>, key_width: int, stride: int, count: int) -> bool {
    forall|i: int, j: int| 0 <= i < j < count ==>
        lex_less(
            #[trigger] entry_key(bytes, key_width, stride, i),
            #[trigger] entry_key(bytes, key_width, stride, j),
        )
}

/// No key in `left[0..left_count)` equals any key in `right[0..right_count)`.
pub open spec fn entries_disjoint(
    left: Seq<u8>,
    left_count: int,
    right: Seq<u8>,
    right_count: int,
    key_width: int,
    stride: int,
) -> bool {
    forall|a: int, b: int| 0 <= a < left_count && 0 <= b < right_count ==>
        #[trigger] entry_key(left, key_width, stride, a)
            != #[trigger] entry_key(right, key_width, stride, b)
}

/// Strictly increasing removal indices, all strictly below `count`.
pub open spec fn remove_indices_valid(remove: Seq<u32>, count: u32) -> bool {
    &&& forall|i: int| 0 <= i < remove.len() ==> #[trigger] remove[i] < count
    &&& forall|i: int, j: int| 0 <= i < j < remove.len() ==> remove[i] < remove[j]
}

/// Surviving original indices in `[start, end)` after excluding `remove[r..]`.
pub open spec fn surviving_from(start: int, end: int, remove: Seq<u32>, r: int) -> Seq<int>
    decreases if end > start { end - start } else { 0 },
{
    if start >= end {
        Seq::empty()
    } else if 0 <= r < remove.len() && remove[r] == start {
        surviving_from(start + 1, end, remove, r + 1)
    } else {
        seq![start] + surviving_from(start + 1, end, remove, r)
    }
}

/// Pure mathematical backward merge of two strictly sorted fixed-stride entry arrays.
pub open spec fn merge_entries_spec(
    old_bytes: Seq<u8>,
    old_count: nat,
    inc_bytes: Seq<u8>,
    inc_count: nat,
    key_width: int,
    stride: int,
) -> Seq<Seq<u8>>
    decreases old_count + inc_count,
{
    if inc_count == 0 {
        Seq::new(old_count, |i: int| entry_slice(old_bytes, stride, i))
    } else if old_count == 0 {
        Seq::new(inc_count, |j: int| entry_slice(inc_bytes, stride, j))
    } else if lex_less(
        entry_key(inc_bytes, key_width, stride, inc_count as int - 1),
        entry_key(old_bytes, key_width, stride, old_count as int - 1),
    ) {
        merge_entries_spec(old_bytes, (old_count - 1) as nat, inc_bytes, inc_count, key_width, stride)
            .push(entry_slice(old_bytes, stride, old_count as int - 1))
    } else {
        merge_entries_spec(old_bytes, old_count, inc_bytes, (inc_count - 1) as nat, key_width, stride)
            .push(entry_slice(inc_bytes, stride, inc_count as int - 1))
    }
}

/// `merge_entries_spec` always produces `old_count + inc_count` entries.
proof fn lemma_merge_entries_len(
    old_bytes: Seq<u8>,
    old_count: nat,
    inc_bytes: Seq<u8>,
    inc_count: nat,
    key_width: int,
    stride: int,
)
    ensures
        merge_entries_spec(old_bytes, old_count, inc_bytes, inc_count, key_width, stride).len()
            == old_count + inc_count,
    decreases old_count + inc_count,
{
    if inc_count > 0 && old_count > 0 {
        if lex_less(
            entry_key(inc_bytes, key_width, stride, inc_count as int - 1),
            entry_key(old_bytes, key_width, stride, old_count as int - 1),
        ) {
            lemma_merge_entries_len(old_bytes, (old_count - 1) as nat, inc_bytes, inc_count, key_width, stride);
        } else {
            lemma_merge_entries_len(old_bytes, old_count, inc_bytes, (inc_count - 1) as nat, key_width, stride);
        }
    }
}

/// Strictly increasing indices satisfy `r <= remove[r]` for every position `r`.
proof fn lemma_remove_indices_lower(remove: Seq<u32>, count: u32, r: int)
    requires
        remove_indices_valid(remove, count),
        0 <= r < remove.len(),
    ensures
        r <= remove[r],
    decreases r,
{
    if r > 0 {
        lemma_remove_indices_lower(remove, count, r - 1);
        assert(remove[r - 1] < remove[r]);
    }
}

/// Strictly increasing indices below `count` have length at most `count`.
proof fn lemma_remove_indices_bound(remove: Seq<u32>, count: u32)
    requires
        remove_indices_valid(remove, count),
    ensures
        remove.len() <= count,
{
    if remove.len() > 0 {
        lemma_remove_indices_lower(remove, count, remove.len() - 1);
        assert(remove[remove.len() - 1] < count);
    }
}

/// A contiguous gap-free run `[a, b)` before the next removal index survives intact.
proof fn lemma_surviving_run(a: int, b: int, end: int, remove: Seq<u32>, r: int)
    requires
        0 <= a <= b <= end,
        0 <= r <= remove.len(),
        r < remove.len() ==> b <= remove[r],
    ensures
        surviving_from(a, end, remove, r)
            == Seq::new((b - a) as nat, |k: int| a + k) + surviving_from(b, end, remove, r),
    decreases b - a,
{
    if a == b {
        assert(Seq::new(0nat, |k: int| a + k) =~= Seq::empty());
        assert(Seq::<int>::empty() + surviving_from(b, end, remove, r) =~= surviving_from(b, end, remove, r));
    } else {
        lemma_surviving_run(a + 1, b, end, remove, r);
        assert(seq![a] + Seq::new((b - a - 1) as nat, |k: int| (a + 1) + k)
            =~= Seq::new((b - a) as nat, |k: int| a + k));
        assert(surviving_from(a, end, remove, r)
            =~= Seq::new((b - a) as nat, |k: int| a + k) + surviving_from(b, end, remove, r));
    }
}

/// Surviving indices are strictly increasing, bounded by `count`, and exclude exactly `remove`.
proof fn lemma_surviving_properties(start: int, end: int, remove: Seq<u32>, r: int)
    requires
        0 <= start <= end,
        0 <= r <= remove.len(),
        forall|i: int| r <= i < remove.len() ==> start <= #[trigger] remove[i] < end,
        forall|i: int, j: int| r <= i < j < remove.len() ==> remove[i] < remove[j],
    ensures
        surviving_from(start, end, remove, r).len() == (end - start) - (remove.len() - r),
        forall|k: int| 0 <= k < surviving_from(start, end, remove, r).len() ==>
            start <= #[trigger] surviving_from(start, end, remove, r)[k] < end,
        forall|a: int, b: int| 0 <= a < b < surviving_from(start, end, remove, r).len() ==>
            surviving_from(start, end, remove, r)[a] < surviving_from(start, end, remove, r)[b],
    decreases end - start,
{
    if start == end {
        if r < remove.len() {
            assert(start <= remove[r] && remove[r] < end);
        }
    } else if r < remove.len() && remove[r] == start {
        assert forall|i: int| r + 1 <= i < remove.len() implies start + 1 <= #[trigger] remove[i] < end by {
            assert(remove[r] < remove[i]);
        }
        lemma_surviving_properties(start + 1, end, remove, r + 1);
    } else {
        assert forall|i: int| r <= i < remove.len() implies start + 1 <= #[trigger] remove[i] < end by {
            if i == r {
                assert(remove[r] >= start && remove[r] != start);
            } else {
                assert(remove[r] >= start && remove[r] != start);
                assert(remove[r] < remove[i]);
            }
        }
        lemma_surviving_properties(start + 1, end, remove, r);
        let tail = surviving_from(start + 1, end, remove, r);
        let full = surviving_from(start, end, remove, r);
        assert(full == seq![start] + tail);
        assert forall|a: int, b: int| 0 <= a < b < full.len() implies full[a] < full[b] by {
            if a == 0 {
                assert(full[b] == tail[b - 1]);
                assert(start + 1 <= tail[b - 1]);
            } else {
                assert(full[a] == tail[a - 1]);
                assert(full[b] == tail[b - 1]);
            }
        }
    }
}

/// Preserving entry order preserves key slices and strict key ordering.
proof fn lemma_entry_slice_key(
    before: Seq<u8>,
    after: Seq<u8>,
    key_width: int,
    stride: int,
    src_i: int,
    dst_i: int,
)
    requires
        0 < key_width <= stride,
        0 <= src_i,
        (src_i + 1) * stride <= before.len(),
        0 <= dst_i,
        (dst_i + 1) * stride <= after.len(),
        entry_slice(after, stride, dst_i) == entry_slice(before, stride, src_i),
    ensures
        entry_key(after, key_width, stride, dst_i) == entry_key(before, key_width, stride, src_i),
{
    assert(0 <= dst_i * stride && (dst_i + 1) * stride == dst_i * stride + stride) by(nonlinear_arith)
        requires dst_i >= 0, stride > 0;
    assert(0 <= src_i * stride && (src_i + 1) * stride == src_i * stride + stride) by(nonlinear_arith)
        requires src_i >= 0, stride > 0;
    assert(entry_key(after, key_width, stride, dst_i)
        =~= entry_slice(after, stride, dst_i).subrange(0, key_width));
    assert(entry_key(before, key_width, stride, src_i)
        =~= entry_slice(before, stride, src_i).subrange(0, key_width));
}

/// Validates that `count` fixed-stride entries in `bytes` have strictly ascending keys.
#[inline(always)]
fn check_entries_sorted(
    bytes: &[u8],
    count: u32,
    key_width: u32,
    entry_stride: u32,
) -> (result: Result<()>)
    requires
        0 < key_width <= entry_stride,
        count as int * entry_stride as int <= bytes.len(),
        count as int * entry_stride as int <= u32::MAX,
    ensures
        result.is_ok() == entries_sorted(bytes@, key_width as int, entry_stride as int, count as int),
    no_unwind
{
    hide(lex_less);
    if count <= 1 {
        return Ok(());
    }
    let stride = entry_stride as usize;
    let kw = key_width as usize;
    let mut i: u32 = 1;
    let mut prev_off: usize = 0;
    let mut cur_off: usize = stride;
    while i < count
        invariant
            1 <= i <= count,
            0 < kw <= stride,
            kw == key_width,
            stride == entry_stride,
            count as int * stride <= bytes.len(),
            count as int * stride <= u32::MAX,
            prev_off == (i as int - 1) * stride,
            cur_off == i as int * stride,
            entries_sorted(bytes@, kw as int, stride as int, i as int),
        decreases count - i,
    {
        proof {
            assert(cur_off + stride <= count as int * stride) by(nonlinear_arith)
                requires i < count, cur_off == i as int * stride, stride > 0;
            assert(prev_off + kw <= cur_off) by(nonlinear_arith)
                requires prev_off == (i as int - 1) * stride, cur_off == i as int * stride, kw <= stride;
            assert(bytes@.subrange(prev_off as int, (prev_off + kw) as int)
                =~= entry_key(bytes@, kw as int, stride as int, i as int - 1));
            assert(bytes@.subrange(cur_off as int, (cur_off + kw) as int)
                =~= entry_key(bytes@, kw as int, stride as int, i as int));
        }
        let ord = compare_lex_bytes(subslice(bytes, prev_off, kw), subslice(bytes, cur_off, kw));
        match ord {
            Ordering::Less => {
                proof {
                    assert forall|a: int, b: int| 0 <= a < b < i as int + 1 implies
                        lex_less(
                            #[trigger] entry_key(bytes@, kw as int, stride as int, a),
                            #[trigger] entry_key(bytes@, kw as int, stride as int, b),
                        ) by {
                        if b == i as int && a < i as int - 1 {
                            lex_transitive(
                                entry_key(bytes@, kw as int, stride as int, a),
                                entry_key(bytes@, kw as int, stride as int, i as int - 1),
                                entry_key(bytes@, kw as int, stride as int, i as int),
                            );
                        }
                    }
                }
            },
            Ordering::Equal => {
                proof {
                    lex_irreflexive(
                        entry_key(bytes@, kw as int, stride as int, i as int - 1),
                        entry_key(bytes@, kw as int, stride as int, i as int),
                    );
                    if entries_sorted(bytes@, kw as int, stride as int, count as int) {
                        assert(lex_less(
                            entry_key(bytes@, kw as int, stride as int, i as int - 1),
                            entry_key(bytes@, kw as int, stride as int, i as int),
                        ));
                    }
                }
                return Err(Error::new(ErrorKind::DuplicateKey, cur_off as u32));
            },
            Ordering::Greater => {
                proof {
                    if entries_sorted(bytes@, kw as int, stride as int, count as int) {
                        assert(lex_less(
                            entry_key(bytes@, kw as int, stride as int, i as int - 1),
                            entry_key(bytes@, kw as int, stride as int, i as int),
                        ));
                        lex_antisymmetric(
                            entry_key(bytes@, kw as int, stride as int, i as int - 1),
                            entry_key(bytes@, kw as int, stride as int, i as int),
                        );
                    }
                }
                return Err(Error::new(ErrorKind::UnsortedKeys, cur_off as u32));
            },
        }
        proof {
            assert(cur_off + stride == (i as int + 1) * stride) by(nonlinear_arith)
                requires cur_off == i as int * stride;
        }
        prev_off = cur_off;
        cur_off += stride;
        i += 1;
    }
    Ok(())
}

/// Copies a single `len`-byte entry from `src_buf[src_off..]` to `dst_buf[dst_off..]`,
/// delegating the byte transfer to [`crate::encode::encode_bytes`].
#[inline(always)]
fn copy_entry(dst_buf: &mut [u8], dst_off: usize, src_buf: &[u8], src_off: usize, len: usize)
    requires
        dst_off + len <= old(dst_buf).len(),
        src_off + len <= src_buf.len(),
    ensures
        final(dst_buf).len() == old(dst_buf).len(),
        forall|p: int| 0 <= p < old(dst_buf).len() ==> final(dst_buf)@[p] ==
            if dst_off <= p < dst_off + len {
                src_buf@[src_off + (p - dst_off)]
            } else {
                old(dst_buf)@[p]
            },
    no_unwind
{
    let ghost before = dst_buf@;
    let source = subslice(src_buf, src_off, len);
    let (_, tail) = dst_buf.split_at_mut(dst_off);
    let (destination, _) = tail.split_at_mut(len);
    crate::encode::encode_bytes(source, destination);
    proof {
        assert forall|p: int| 0 <= p < before.len() implies dst_buf@[p] ==
            if dst_off <= p < dst_off + len {
                src_buf@[src_off + (p - dst_off)]
            } else {
                before[p]
            }
        by {
            if dst_off <= p < dst_off + len {
                assert(destination@[p - dst_off] == source@[p - dst_off]);
            }
        }
    }
}

/// Removes the entries at strictly increasing `remove_indices` from a fixed-stride
/// entry array in place, compacting surviving runs leftward with [`move_bytes`].
///
/// Preflights geometry, arithmetic bounds, slice containment, and strictly
/// increasing `remove_indices < count` before writing a single byte (zero writes on error:
/// any `Err` leaves `entries` completely unchanged).
///
/// On `Ok(new_count)`, returns `count - remove_indices.len()`, writes the exact
/// surviving entries into `entries[0 .. new_count * entry_stride]` in original
/// order (preserving sortedness whenever the input was sorted), and leaves all
/// bytes at `>= count * entry_stride` untouched.
#[verifier::spinoff_prover]
#[verifier::rlimit(120)]
pub fn remove_sorted_fixed_entries(
    entries: &mut [u8],
    count: u32,
    key_width: u32,
    entry_stride: u32,
    remove_indices: &[u32],
) -> (result: Result<u32>)
    ensures
        final(entries).len() == old(entries).len(),
        result.is_err() ==> final(entries)@ == old(entries)@,
        result.is_ok() == (
            0 < key_width <= entry_stride
            && count as int * entry_stride as int <= u32::MAX
            && count as int * entry_stride as int <= old(entries).len()
            && remove_indices_valid(remove_indices@, count)
        ),
        result.is_ok() ==> {
            let new_count = result.unwrap();
            let kept = surviving_from(0, count as int, remove_indices@, 0);
            &&& new_count == count as int - remove_indices.len()
            &&& kept.len() == new_count as int
            &&& forall|k: int| 0 <= k < new_count ==>
                #[trigger] entry_slice(final(entries)@, entry_stride as int, k)
                    == entry_slice(old(entries)@, entry_stride as int, kept[k])
            &&& forall|p: int| count as int * entry_stride as int <= p < old(entries).len() ==>
                final(entries)@[p] == old(entries)@[p]
            &&& (entries_sorted(old(entries)@, key_width as int, entry_stride as int, count as int) ==>
                entries_sorted(final(entries)@, key_width as int, entry_stride as int, new_count as int))
        },
    no_unwind
{
    hide(lex_less);
    if key_width == 0 || entry_stride == 0 || key_width > entry_stride {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let total_bytes = match count.checked_mul(entry_stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (total_bytes as usize) > entries.len() {
        return Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET));
    }

    // Preflight: verify remove_indices are strictly increasing and < count before any write.
    let mut p: usize = 0;
    while p < remove_indices.len()
        invariant
            p <= remove_indices.len(),
            forall|i: int| 0 <= i < p ==> #[trigger] remove_indices@[i] < count,
            forall|i: int, j: int| 0 <= i < j < p ==> remove_indices@[i] < remove_indices@[j],
        decreases remove_indices.len() - p,
    {
        let idx = remove_indices[p];
        if idx >= count {
            return Err(Error::new(ErrorKind::IndexOutOfBounds, Error::NO_OFFSET));
        }
        if p > 0 {
            let prev = remove_indices[p - 1];
            if idx == prev {
                return Err(Error::new(ErrorKind::DuplicateIndex, Error::NO_OFFSET));
            }
            if idx < prev {
                return Err(Error::new(ErrorKind::UnsortedKeys, Error::NO_OFFSET));
            }
        }
        p += 1;
    }

    let ghost before = entries@;
    let ghost kept = surviving_from(0, count as int, remove_indices@, 0);
    proof {
        lemma_remove_indices_bound(remove_indices@, count);
        lemma_surviving_properties(0, count as int, remove_indices@, 0);
    }

    if remove_indices.is_empty() {
        proof {
            lemma_surviving_run(0, count as int, count as int, remove_indices@, 0);
            assert(kept =~= Seq::new(count as nat, |k: int| k));
        }
        return Ok(count);
    }

    // Entries [0..remove_indices[0]) are already in place; skip moving them.
    let first = remove_indices[0];
    let mut write_idx: u32 = first;
    let mut read_idx: u32 = first + 1;
    let mut r: usize = 1;
    proof {
        lemma_surviving_run(0, first as int, count as int, remove_indices@, 0);
        assert(surviving_from(first as int, count as int, remove_indices@, 0)
            == surviving_from(first as int + 1, count as int, remove_indices@, 1));
        assert(kept == Seq::new(first as nat, |k: int| k)
            + surviving_from(read_idx as int, count as int, remove_indices@, 1));
        assert(write_idx <= kept.len());
    }

    while r < remove_indices.len()
        invariant
            1 <= r <= remove_indices.len(),
            0 < key_width <= entry_stride,
            count as int * entry_stride as int == total_bytes as int,
            total_bytes as int <= before.len(),
            entries.len() == before.len(),
            remove_indices_valid(remove_indices@, count),
            remove_indices.len() <= count,
            write_idx <= read_idx <= count,
            write_idx <= kept.len(),
            read_idx == remove_indices@[r as int - 1] + 1,
            write_idx + r == read_idx,
            kept == surviving_from(0, count as int, remove_indices@, 0),
            kept.len() == count as int - remove_indices.len(),
            kept.subrange(write_idx as int, kept.len() as int)
                == surviving_from(read_idx as int, count as int, remove_indices@, r as int),
            forall|k: int| 0 <= k < write_idx ==>
                #[trigger] entry_slice(entries@, entry_stride as int, k)
                    == entry_slice(before, entry_stride as int, kept[k]),
            forall|q: int| read_idx as int * entry_stride as int <= q < before.len() ==>
                entries@[q] == before[q],
        decreases remove_indices.len() - r,
    {
        let idx = remove_indices[r];
        let run_len = idx - read_idx;
        let ghost old_write_idx = write_idx;
        proof {
            lemma_surviving_run(read_idx as int, idx as int, count as int, remove_indices@, r as int);
            assert(surviving_from(idx as int, count as int, remove_indices@, r as int)
                == surviving_from(idx as int + 1, count as int, remove_indices@, r as int + 1));
            assert(kept.subrange(write_idx as int, kept.len() as int)
                == Seq::new(run_len as nat, |k: int| read_idx as int + k)
                    + surviving_from(idx as int + 1, count as int, remove_indices@, r as int + 1));
            assert(write_idx + run_len <= kept.len());
            assert(write_idx + run_len <= idx);
            assert(idx as int * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                requires idx < count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
            assert(read_idx as int * entry_stride as int <= idx as int * entry_stride as int) by(nonlinear_arith)
                requires read_idx <= idx, entry_stride > 0;
            assert(write_idx as int * entry_stride as int <= read_idx as int * entry_stride as int) by(nonlinear_arith)
                requires write_idx <= read_idx, entry_stride > 0;
        }
        if run_len > 0 {
            let src_start = read_idx * entry_stride;
            let src_end = idx * entry_stride;
            let dst = write_idx * entry_stride;
            let ghost mid = entries@;
            proof {
                assert(src_end - src_start == run_len as int * entry_stride as int) by(nonlinear_arith)
                    requires src_start == read_idx as int * entry_stride as int,
                        src_end == idx as int * entry_stride as int,
                        run_len == idx - read_idx;
                assert(dst + (src_end - src_start) == (write_idx + run_len) as int * entry_stride as int) by(nonlinear_arith)
                    requires dst == write_idx as int * entry_stride as int,
                        src_end - src_start == run_len as int * entry_stride as int;
                assert((write_idx + run_len) as int * entry_stride as int <= idx as int * entry_stride as int) by(nonlinear_arith)
                    requires write_idx + run_len <= idx, entry_stride > 0;
            }
            let move_res = move_bytes(entries, Span { start: src_start, end: src_end }, dst);
            proof { assert(move_res.is_ok()); }
            match move_res {
                Ok(()) => {},
                Err(e) => return Err(e),
            }
            proof {
                assert forall|k: int| 0 <= k < write_idx + run_len implies
                    #[trigger] entry_slice(entries@, entry_stride as int, k)
                        == entry_slice(before, entry_stride as int, kept[k]) by {
                    if k < write_idx {
                        assert(0 <= (k * entry_stride as int)
                            && (k * entry_stride as int) < ((k + 1) * entry_stride as int)
                            && ((k + 1) * entry_stride as int) <= dst as int) by(nonlinear_arith)
                            requires 0 <= k < write_idx, dst == write_idx as int * entry_stride as int, entry_stride > 0;
                        assert(entry_slice(entries@, entry_stride as int, k)
                            =~= entry_slice(mid, entry_stride as int, k));
                    } else {
                        let j = k - write_idx as int;
                        assert(0 <= j < run_len);
                        assert(kept[k] == read_idx as int + j) by {
                            let sub = kept.subrange(write_idx as int, kept.len() as int);
                            assert(kept[k] == sub[j]);
                        }
                        assert(0 <= k * entry_stride as int
                            && (k + 1) * entry_stride as int == k * entry_stride as int + entry_stride as int
                            && k * entry_stride as int == dst as int + j * entry_stride as int) by(nonlinear_arith)
                            requires k == write_idx as int + j, dst == write_idx as int * entry_stride as int,
                                j >= 0, entry_stride > 0;
                        assert(0 <= (read_idx as int + j) * entry_stride as int
                            && (read_idx as int + j + 1) * entry_stride as int == (read_idx as int + j) * entry_stride as int + entry_stride as int
                            && (read_idx as int + j) * entry_stride as int == src_start as int + j * entry_stride as int
                            && (read_idx as int + j + 1) * entry_stride as int <= src_end as int) by(nonlinear_arith)
                            requires src_start == read_idx as int * entry_stride as int,
                                src_end == idx as int * entry_stride as int,
                                0 <= j < run_len, run_len == idx - read_idx, entry_stride > 0;
                        assert forall|off: int| 0 <= off < entry_stride as int implies
                            entry_slice(entries@, entry_stride as int, k)[off]
                                == entry_slice(before, entry_stride as int, kept[k])[off] by {
                            let p_dst = k * entry_stride as int + off;
                            let p_src = src_start as int + (p_dst - dst as int);
                            assert(dst <= p_dst < dst + (src_end - src_start));
                            assert(entries@[p_dst] == mid[p_src]);
                            assert(p_src >= read_idx as int * entry_stride as int);
                            assert(mid[p_src] == before[p_src]);
                        }
                        assert(entry_slice(entries@, entry_stride as int, k)
                            =~= entry_slice(before, entry_stride as int, kept[k]));
                    }
                }
                assert forall|q: int| (idx as int + 1) * entry_stride as int <= q < before.len() implies
                    entries@[q] == before[q] by {
                    assert(dst + (src_end - src_start) <= idx as int * entry_stride as int);
                    assert(idx as int * entry_stride as int <= (idx as int + 1) * entry_stride as int) by(nonlinear_arith)
                        requires entry_stride > 0;
                    assert(entries@[q] == mid[q]);
                    assert(q >= read_idx as int * entry_stride as int) by(nonlinear_arith)
                        requires read_idx <= idx, entry_stride > 0, q >= (idx as int + 1) * entry_stride as int;
                    assert(mid[q] == before[q]);
                }
            }
            write_idx += run_len;
        } else {
            proof {
                assert forall|q: int| (idx as int + 1) * entry_stride as int <= q < before.len() implies
                    entries@[q] == before[q] by {
                    assert(q >= read_idx as int * entry_stride as int) by(nonlinear_arith)
                        requires read_idx == idx, entry_stride > 0, q >= (idx as int + 1) * entry_stride as int;
                }
            }
        }
        proof {
            let sub = kept.subrange(old_write_idx as int, kept.len() as int);
            assert(sub == Seq::new(run_len as nat, |k: int| read_idx as int + k)
                + surviving_from(idx as int + 1, count as int, remove_indices@, r as int + 1));
            assert(kept.subrange(write_idx as int, kept.len() as int)
                =~= sub.subrange(run_len as int, sub.len() as int));
            assert(kept.subrange(write_idx as int, kept.len() as int)
                =~= surviving_from(idx as int + 1, count as int, remove_indices@, r as int + 1));
        }
        read_idx = idx + 1;
        r += 1;
    }

    // Move final trailing surviving run [read_idx..count) leftward.
    let tail_len = count - read_idx;
    proof {
        lemma_surviving_run(read_idx as int, count as int, count as int, remove_indices@, remove_indices.len() as int);
        assert(surviving_from(count as int, count as int, remove_indices@, remove_indices.len() as int) =~= Seq::empty());
        assert(kept.subrange(write_idx as int, kept.len() as int)
            =~= Seq::new(tail_len as nat, |k: int| read_idx as int + k));
        assert(write_idx + tail_len == count - remove_indices.len());
    }
    if tail_len > 0 {
        proof {
            assert(read_idx as int * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                requires read_idx <= count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
            assert(write_idx as int * entry_stride as int <= read_idx as int * entry_stride as int) by(nonlinear_arith)
                requires write_idx <= read_idx, entry_stride > 0;
        }
        let src_start = read_idx * entry_stride;
        let src_end = total_bytes;
        let dst = write_idx * entry_stride;
        let ghost mid = entries@;
        proof {
            assert(src_end - src_start == tail_len as int * entry_stride as int) by(nonlinear_arith)
                requires src_start == read_idx as int * entry_stride as int,
                    src_end == count as int * entry_stride as int,
                    tail_len == count - read_idx;
            assert(dst + (src_end - src_start) == (write_idx + tail_len) as int * entry_stride as int) by(nonlinear_arith)
                requires dst == write_idx as int * entry_stride as int,
                    src_end - src_start == tail_len as int * entry_stride as int;
            assert((write_idx + tail_len) as int * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                requires write_idx + tail_len <= count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
        }
        let move_res = move_bytes(entries, Span { start: src_start, end: src_end }, dst);
        proof { assert(move_res.is_ok()); }
        match move_res {
            Ok(()) => {},
            Err(e) => return Err(e),
        }
        proof {
            assert forall|k: int| 0 <= k < write_idx + tail_len implies
                #[trigger] entry_slice(entries@, entry_stride as int, k)
                    == entry_slice(before, entry_stride as int, kept[k]) by {
                if k < write_idx {
                    assert(0 <= (k * entry_stride as int)
                        && (k * entry_stride as int) < ((k + 1) * entry_stride as int)
                        && ((k + 1) * entry_stride as int) <= dst as int) by(nonlinear_arith)
                        requires 0 <= k < write_idx, dst == write_idx as int * entry_stride as int, entry_stride > 0;
                    assert(entry_slice(entries@, entry_stride as int, k)
                        =~= entry_slice(mid, entry_stride as int, k));
                } else {
                    let j = k - write_idx as int;
                    assert(0 <= j < tail_len);
                    assert(kept[k] == read_idx as int + j) by {
                        let sub = kept.subrange(write_idx as int, kept.len() as int);
                        assert(kept[k] == sub[j]);
                    }
                    assert(0 <= k * entry_stride as int
                        && (k + 1) * entry_stride as int == k * entry_stride as int + entry_stride as int
                        && k * entry_stride as int == dst as int + j * entry_stride as int) by(nonlinear_arith)
                        requires k == write_idx as int + j, dst == write_idx as int * entry_stride as int,
                            j >= 0, entry_stride > 0;
                    assert(0 <= (read_idx as int + j) * entry_stride as int
                        && (read_idx as int + j + 1) * entry_stride as int == (read_idx as int + j) * entry_stride as int + entry_stride as int
                        && (read_idx as int + j) * entry_stride as int == src_start as int + j * entry_stride as int
                        && (read_idx as int + j + 1) * entry_stride as int <= src_end as int) by(nonlinear_arith)
                        requires src_start == read_idx as int * entry_stride as int,
                            src_end == count as int * entry_stride as int,
                            0 <= j < tail_len, tail_len == count - read_idx, entry_stride > 0;
                    assert forall|off: int| 0 <= off < entry_stride as int implies
                        entry_slice(entries@, entry_stride as int, k)[off]
                            == entry_slice(before, entry_stride as int, kept[k])[off] by {
                        let p_dst = k * entry_stride as int + off;
                        let p_src = src_start as int + (p_dst - dst as int);
                        assert(dst <= p_dst < dst + (src_end - src_start));
                        assert(entries@[p_dst] == mid[p_src]);
                        assert(p_src >= read_idx as int * entry_stride as int);
                        assert(mid[p_src] == before[p_src]);
                    }
                    assert(entry_slice(entries@, entry_stride as int, k)
                        =~= entry_slice(before, entry_stride as int, kept[k]));
                }
            }
            assert forall|q: int| total_bytes as int <= q < before.len() implies
                entries@[q] == before[q] by {
                assert(dst + (src_end - src_start) <= total_bytes as int);
                assert(entries@[q] == mid[q]);
                assert(q >= read_idx as int * entry_stride as int);
                assert(mid[q] == before[q]);
            }
        }
        write_idx += tail_len;
    } else {
        proof {
            assert forall|q: int| total_bytes as int <= q < before.len() implies
                entries@[q] == before[q] by {
                assert(read_idx == count);
                assert(read_idx as int * entry_stride as int == total_bytes as int);
            }
        }
    }

    proof {
        if entries_sorted(before, key_width as int, entry_stride as int, count as int) {
            assert forall|a: int, b: int| 0 <= a < b < write_idx implies
                lex_less(
                    #[trigger] entry_key(entries@, key_width as int, entry_stride as int, a),
                    #[trigger] entry_key(entries@, key_width as int, entry_stride as int, b),
                ) by {
                assert(0 <= kept[a] < kept[b] < count);
                assert((kept[a] + 1) * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                    requires kept[a] < count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
                assert((kept[b] + 1) * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                    requires kept[b] < count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
                assert((a + 1) * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                    requires a < write_idx <= count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
                assert((b + 1) * entry_stride as int <= total_bytes as int) by(nonlinear_arith)
                    requires b < write_idx <= count, count as int * entry_stride as int == total_bytes as int, entry_stride > 0;
                lemma_entry_slice_key(before, entries@, key_width as int, entry_stride as int, kept[a], a);
                lemma_entry_slice_key(before, entries@, key_width as int, entry_stride as int, kept[b], b);
            }
        }
    }
    Ok(write_idx)
}

/// Merges `incoming_count` strictly sorted fixed-stride entries from `incoming`
/// into `old_count` strictly sorted fixed-stride entries already stored at the
/// start of `buf`, in place and backward in `O(old_count + incoming_count)` with
/// zero heap allocation.
///
/// Duplicate-key policy: **reject duplicates** - any key present in both `buf`
/// and `incoming` (or duplicated within either slice) causes an `Err(DuplicateKey)`
/// before a single byte of `buf` is modified.
///
/// Preflights geometry, arithmetic bounds, input lengths, `buf` capacity
/// (`ErrorKind::Capacity`), strict sortedness of both `buf[..old_bytes]` and
/// `incoming[..incoming_bytes]`, and key disjointness BEFORE writing a single
/// byte (any `Err` leaves `buf` completely unchanged).
///
/// On `Ok(new_count)`, returns `old_count + incoming_count`, writes the exact
/// merged sorted entry sequence (`merge_entries_spec`) into
/// `buf[0 .. new_count * entry_stride]`, preserves strict key order, and leaves
/// all bytes at `>= new_count * entry_stride` untouched.
#[verifier::spinoff_prover]
pub fn merge_sorted_fixed_entries(
    buf: &mut [u8],
    old_count: u32,
    key_width: u32,
    entry_stride: u32,
    incoming: &[u8],
    incoming_count: u32,
) -> (result: Result<u32>)
    ensures
        final(buf).len() == old(buf).len(),
        result.is_err() ==> final(buf)@ == old(buf)@,
        result.is_ok() == (
            0 < key_width <= entry_stride
            && old_count as int * entry_stride as int <= u32::MAX
            && incoming_count as int * entry_stride as int <= u32::MAX
            && old_count as int + incoming_count as int <= u32::MAX
            && (old_count as int + incoming_count as int) * entry_stride as int <= u32::MAX
            && old_count as int * entry_stride as int <= old(buf).len()
            && incoming_count as int * entry_stride as int <= incoming.len()
            && (old_count as int + incoming_count as int) * entry_stride as int <= old(buf).len()
            && entries_sorted(old(buf)@, key_width as int, entry_stride as int, old_count as int)
            && entries_sorted(incoming@, key_width as int, entry_stride as int, incoming_count as int)
            && entries_disjoint(
                old(buf)@,
                old_count as int,
                incoming@,
                incoming_count as int,
                key_width as int,
                entry_stride as int,
            )
        ),
        result.is_ok() ==> {
            let new_count = result.unwrap();
            let expected = merge_entries_spec(
                old(buf)@,
                old_count as nat,
                incoming@,
                incoming_count as nat,
                key_width as int,
                entry_stride as int,
            );
            &&& new_count == old_count as int + incoming_count as int
            &&& expected.len() == new_count as int
            &&& entries_sorted(final(buf)@, key_width as int, entry_stride as int, new_count as int)
            &&& forall|k: int| 0 <= k < new_count ==>
                #[trigger] entry_slice(final(buf)@, entry_stride as int, k) == expected[k]
            &&& forall|p: int| new_count as int * entry_stride as int <= p < old(buf).len() ==>
                final(buf)@[p] == old(buf)@[p]
        },
    no_unwind
{
    hide(lex_less);
    if key_width == 0 || entry_stride == 0 || key_width > entry_stride {
        return Err(Error::new(ErrorKind::InvalidSchema, Error::NO_OFFSET));
    }
    let old_bytes = match old_count.checked_mul(entry_stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let incoming_bytes = match incoming_count.checked_mul(entry_stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let new_count = match old_count.checked_add(incoming_count) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    let new_bytes = match new_count.checked_mul(entry_stride) {
        Some(v) => v,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (old_bytes as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET));
    }
    if (incoming_bytes as usize) > incoming.len() {
        return Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET));
    }
    if (new_bytes as usize) > buf.len() {
        return Err(Error::new(ErrorKind::Capacity, Error::NO_OFFSET));
    }

    // Preflight 1 & 2: both old and incoming must be strictly sorted.
    match check_entries_sorted(buf, old_count, key_width, entry_stride) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }
    match check_entries_sorted(incoming, incoming_count, key_width, entry_stride) {
        Ok(()) => {},
        Err(e) => return Err(e),
    }

    // Preflight 3: O(old_count + incoming_count) two-pointer disjointness check.
    let stride = entry_stride as usize;
    let kw = key_width as usize;
    {
        let mut scan_o: u32 = 0;
        let mut scan_i: u32 = 0;
        while scan_o < old_count && scan_i < incoming_count
            invariant
                scan_o <= old_count,
                scan_i <= incoming_count,
                0 < kw <= stride,
                kw == key_width,
                stride == entry_stride,
                old_count as int * stride == old_bytes as int,
                incoming_count as int * stride == incoming_bytes as int,
                old_bytes as int <= buf.len(),
                incoming_bytes as int <= incoming.len(),
                entries_sorted(buf@, kw as int, stride as int, old_count as int),
                entries_sorted(incoming@, kw as int, stride as int, incoming_count as int),
                forall|a: int, b: int| 0 <= a < old_count && 0 <= b < incoming_count
                    && (a < scan_o || b < scan_i) ==>
                    #[trigger] entry_key(buf@, kw as int, stride as int, a)
                        != #[trigger] entry_key(incoming@, kw as int, stride as int, b),
            decreases (old_count - scan_o) + (incoming_count - scan_i),
        {
            proof {
                assert(scan_o as int * stride + stride <= old_bytes as int) by(nonlinear_arith)
                    requires scan_o < old_count, old_count as int * stride == old_bytes as int, stride > 0;
                assert(scan_i as int * stride + stride <= incoming_bytes as int) by(nonlinear_arith)
                    requires scan_i < incoming_count, incoming_count as int * stride == incoming_bytes as int, stride > 0;
            }
            let o_off = (scan_o as usize) * stride;
            let i_off = (scan_i as usize) * stride;
            proof {
                assert(buf@.subrange(o_off as int, (o_off + kw) as int)
                    =~= entry_key(buf@, kw as int, stride as int, scan_o as int));
                assert(incoming@.subrange(i_off as int, (i_off + kw) as int)
                    =~= entry_key(incoming@, kw as int, stride as int, scan_i as int));
            }
            let ord = compare_lex_bytes(subslice(buf, o_off, kw), subslice(incoming, i_off, kw));
            match ord {
                Ordering::Equal => {
                    return Err(Error::new(ErrorKind::DuplicateKey, Error::NO_OFFSET));
                },
                Ordering::Less => {
                    proof {
                        assert forall|b: int| scan_i <= b < incoming_count implies
                            entry_key(buf@, kw as int, stride as int, scan_o as int)
                                != entry_key(incoming@, kw as int, stride as int, b) by {
                            if b > scan_i as int {
                                lex_transitive(
                                    entry_key(buf@, kw as int, stride as int, scan_o as int),
                                    entry_key(incoming@, kw as int, stride as int, scan_i as int),
                                    entry_key(incoming@, kw as int, stride as int, b),
                                );
                            }
                            if entry_key(buf@, kw as int, stride as int, scan_o as int)
                                == entry_key(incoming@, kw as int, stride as int, b)
                            {
                                lex_irreflexive(
                                    entry_key(buf@, kw as int, stride as int, scan_o as int),
                                    entry_key(incoming@, kw as int, stride as int, b),
                                );
                            }
                        }
                    }
                    scan_o += 1;
                },
                Ordering::Greater => {
                    proof {
                        assert forall|a: int| scan_o <= a < old_count implies
                            entry_key(buf@, kw as int, stride as int, a)
                                != entry_key(incoming@, kw as int, stride as int, scan_i as int) by {
                            if a > scan_o as int {
                                lex_transitive(
                                    entry_key(incoming@, kw as int, stride as int, scan_i as int),
                                    entry_key(buf@, kw as int, stride as int, scan_o as int),
                                    entry_key(buf@, kw as int, stride as int, a),
                                );
                            }
                            if entry_key(buf@, kw as int, stride as int, a)
                                == entry_key(incoming@, kw as int, stride as int, scan_i as int)
                            {
                                lex_irreflexive(
                                    entry_key(buf@, kw as int, stride as int, a),
                                    entry_key(incoming@, kw as int, stride as int, scan_i as int),
                                );
                            }
                        }
                    }
                    scan_i += 1;
                },
            }
        }
        proof {
            assert(entries_disjoint(
                buf@,
                old_count as int,
                incoming@,
                incoming_count as int,
                kw as int,
                stride as int,
            ));
        }
    }

    if incoming_count == 0 {
        return Ok(old_count);
    }

    // Backward in-place merge: all preflight checks have succeeded.
    let ghost old_buf = buf@;
    let ghost inc = incoming@;
    let ghost expected = merge_entries_spec(
        old_buf,
        old_count as nat,
        inc,
        incoming_count as nat,
        kw as int,
        stride as int,
    );
    let mut oi: u32 = old_count;
    let mut ii: u32 = incoming_count;
    let mut wi: u32 = new_count;
    proof {
        assert(old_bytes as int <= new_bytes as int) by(nonlinear_arith)
            requires old_count <= new_count, old_count as int * stride == old_bytes as int,
                new_count as int * stride == new_bytes as int, stride > 0;
        lemma_merge_entries_len(old_buf, old_count as nat, inc, incoming_count as nat, kw as int, stride as int);
    }

    while ii > 0
        invariant
            0 <= oi <= old_count,
            0 <= ii <= incoming_count,
            wi == oi + ii,
            new_count == old_count + incoming_count,
            0 < kw <= stride,
            kw == key_width,
            stride == entry_stride,
            old_count as int * stride == old_bytes as int,
            incoming_count as int * stride == incoming_bytes as int,
            new_count as int * stride == new_bytes as int,
            old_bytes as int <= new_bytes as int,
            oi as int * stride <= old_bytes as int,
            new_bytes as int <= old_buf.len(),
            incoming_bytes as int <= inc.len(),
            buf.len() == old_buf.len(),
            inc == incoming@,
            entries_sorted(old_buf, kw as int, stride as int, old_count as int),
            entries_sorted(inc, kw as int, stride as int, incoming_count as int),
            entries_disjoint(old_buf, old_count as int, inc, incoming_count as int, kw as int, stride as int),
            expected == merge_entries_spec(old_buf, old_count as nat, inc, incoming_count as nat, kw as int, stride as int),
            expected == merge_entries_spec(old_buf, oi as nat, inc, ii as nat, kw as int, stride as int)
                + Seq::new((new_count - wi) as nat, |k: int| entry_slice(buf@, stride as int, wi as int + k)),
            merge_entries_spec(old_buf, oi as nat, inc, ii as nat, kw as int, stride as int).len() == wi as int,
            forall|p: int| 0 <= p < oi as int * stride ==> buf@[p] == old_buf[p],
            forall|p: int| new_bytes as int <= p < old_buf.len() ==> buf@[p] == old_buf[p],
            forall|a: int, b: int| wi <= a < b < new_count ==>
                lex_less(
                    #[trigger] entry_key(buf@, kw as int, stride as int, a),
                    #[trigger] entry_key(buf@, kw as int, stride as int, b),
                ),
            wi < new_count && oi > 0 ==>
                lex_less(
                    entry_key(old_buf, kw as int, stride as int, oi as int - 1),
                    entry_key(buf@, kw as int, stride as int, wi as int),
                ),
            wi < new_count && ii > 0 ==>
                lex_less(
                    entry_key(inc, kw as int, stride as int, ii as int - 1),
                    entry_key(buf@, kw as int, stride as int, wi as int),
                ),
        decreases wi,
    {
        let ghost mid = buf@;
        let dst_idx = wi - 1;
        let inc_idx = ii - 1;
        proof {
            assert(dst_idx >= oi);
            assert(dst_idx as int * stride + stride <= new_bytes as int) by(nonlinear_arith)
                requires dst_idx < new_count, new_count as int * stride == new_bytes as int, stride > 0;
            assert(inc_idx as int * stride + stride <= incoming_bytes as int) by(nonlinear_arith)
                requires inc_idx < incoming_count, incoming_count as int * stride == incoming_bytes as int, stride > 0;
            assert(dst_idx as int * stride >= oi as int * stride) by(nonlinear_arith)
                requires dst_idx >= oi, stride > 0;
        }
        let dst_off_u32 = dst_idx * entry_stride;
        let dst_off = dst_off_u32 as usize;
        let inc_off = (inc_idx as usize) * stride;
        let take_old = if oi > 0 {
            let old_idx = oi - 1;
            proof {
                assert(old_idx as int * stride + stride == oi as int * stride) by(nonlinear_arith)
                    requires old_idx + 1 == oi;
            }
            let old_off = (old_idx as usize) * stride;
            proof {
                assert(buf@.subrange(old_off as int, (old_off + kw) as int)
                    =~= entry_key(old_buf, kw as int, stride as int, old_idx as int));
                assert(incoming@.subrange(inc_off as int, (inc_off + kw) as int)
                    =~= entry_key(inc, kw as int, stride as int, inc_idx as int));
            }
            let ord = compare_lex_bytes(subslice(buf, old_off, kw), subslice(incoming, inc_off, kw));
            proof {
                // Disjointness rules out Ordering::Equal.
                assert(entry_key(old_buf, kw as int, stride as int, old_idx as int)
                    != entry_key(inc, kw as int, stride as int, inc_idx as int));
                assert(ord != Ordering::Equal);
            }
            matches!(ord, Ordering::Greater)
        } else {
            false
        };

        if take_old {
            let old_idx = oi - 1;
            proof {
                assert(old_idx as int * stride + stride == oi as int * stride) by(nonlinear_arith)
                    requires old_idx + 1 == oi;
                assert(oi as int * stride <= dst_off_u32 as int) by(nonlinear_arith)
                    requires oi <= dst_idx, dst_off_u32 == dst_idx as int * stride, stride > 0;
            }
            let src_start = old_idx * entry_stride;
            let src_end = oi * entry_stride;
            let move_res = move_bytes(buf, Span { start: src_start, end: src_end }, dst_off_u32);
            proof { assert(move_res.is_ok()); }
            match move_res {
                Ok(()) => {},
                Err(e) => return Err(e),
            }
            proof {
                assert(0 <= dst_idx as int * stride as int
                    && (dst_idx as int + 1) * stride as int == dst_off as int + stride as int
                    && dst_off as int + stride as int <= buf.len()) by(nonlinear_arith)
                    requires dst_off == dst_idx as int * stride, dst_off + stride <= new_bytes as int,
                        new_bytes as int <= buf.len(), stride > 0;
                assert(0 <= old_idx as int * stride as int
                    && (old_idx as int + 1) * stride as int == src_start as int + stride as int
                    && src_start as int + stride as int <= old_buf.len()) by(nonlinear_arith)
                    requires src_start == old_idx as int * stride, old_idx + 1 == oi,
                        oi as int * stride <= old_bytes as int, old_bytes as int <= new_bytes as int,
                        new_bytes as int <= old_buf.len(), stride > 0;
                assert(entry_slice(buf@, stride as int, dst_idx as int)
                    =~= entry_slice(old_buf, stride as int, old_idx as int)) by {
                    assert forall|off: int| 0 <= off < stride as int implies
                        entry_slice(buf@, stride as int, dst_idx as int)[off]
                            == entry_slice(old_buf, stride as int, old_idx as int)[off] by {
                        let p = dst_off as int + off;
                        assert(buf@[p] == mid[src_start as int + off]);
                        assert(src_start as int + off < oi as int * stride);
                        assert(mid[src_start as int + off] == old_buf[src_start as int + off]);
                    }
                }
                lemma_entry_slice_key(old_buf, buf@, kw as int, stride as int, old_idx as int, dst_idx as int);
                // Frame for entries already in wi..new_count
                assert forall|k: int| wi <= k < new_count implies
                    #[trigger] entry_slice(buf@, stride as int, k) == entry_slice(mid, stride as int, k) by {
                    assert(0 <= (k * stride as int)
                        && (k * stride as int) < ((k + 1) * stride as int)
                        && (k * stride as int) >= (wi as int * stride as int)
                        && ((k + 1) * stride as int) <= new_bytes as int) by(nonlinear_arith)
                        requires wi <= k < new_count, new_count as int * stride == new_bytes as int, stride > 0;
                    assert(dst_off + stride == wi as int * stride as int) by(nonlinear_arith)
                        requires dst_idx + 1 == wi, dst_off == dst_idx as int * stride;
                    assert(entry_slice(buf@, stride as int, k) =~= entry_slice(mid, stride as int, k));
                }
                assert forall|k: int| wi <= k < new_count implies
                    #[trigger] entry_key(buf@, kw as int, stride as int, k)
                        == entry_key(mid, kw as int, stride as int, k) by {
                    assert((k + 1) * stride as int <= new_bytes as int) by(nonlinear_arith)
                        requires k < new_count, new_count as int * stride == new_bytes as int, stride > 0;
                    lemma_entry_slice_key(mid, buf@, kw as int, stride as int, k, k);
                }
                // Sortedness of [dst_idx..new_count)
                assert forall|a: int, b: int| dst_idx <= a < b < new_count implies
                    lex_less(
                        #[trigger] entry_key(buf@, kw as int, stride as int, a),
                        #[trigger] entry_key(buf@, kw as int, stride as int, b),
                    ) by {
                    if a == dst_idx as int {
                        if b == wi as int {
                            assert(lex_less(
                                entry_key(old_buf, kw as int, stride as int, old_idx as int),
                                entry_key(mid, kw as int, stride as int, wi as int),
                            ));
                        } else {
                            lex_transitive(
                                entry_key(old_buf, kw as int, stride as int, old_idx as int),
                                entry_key(mid, kw as int, stride as int, wi as int),
                                entry_key(mid, kw as int, stride as int, b),
                            );
                        }
                    }
                }
                // Lower bounds for next step
                assert(lex_less(
                    entry_key(inc, kw as int, stride as int, inc_idx as int),
                    entry_key(buf@, kw as int, stride as int, dst_idx as int),
                ));
                if old_idx > 0 {
                    assert(lex_less(
                        entry_key(old_buf, kw as int, stride as int, old_idx as int - 1),
                        entry_key(old_buf, kw as int, stride as int, old_idx as int),
                    ));
                }
                // Spec equivalence
                let prev_spec = merge_entries_spec(old_buf, oi as nat, inc, ii as nat, kw as int, stride as int);
                let next_spec = merge_entries_spec(old_buf, old_idx as nat, inc, ii as nat, kw as int, stride as int);
                assert(prev_spec == next_spec.push(entry_slice(old_buf, stride as int, old_idx as int)));
                let old_suf = Seq::new((new_count - wi) as nat, |k: int| entry_slice(mid, stride as int, wi as int + k));
                let new_suf = Seq::new((new_count - dst_idx) as nat, |k: int| entry_slice(buf@, stride as int, dst_idx as int + k));
                assert(new_suf =~= seq![entry_slice(old_buf, stride as int, old_idx as int)] + old_suf);
                assert(next_spec + new_suf =~= prev_spec + old_suf);
            }
            oi = old_idx;
            wi = dst_idx;
        } else {
            copy_entry(buf, dst_off, incoming, inc_off, stride);
            proof {
                assert(0 <= dst_idx as int * stride as int
                    && (dst_idx as int + 1) * stride as int == dst_off as int + stride as int
                    && dst_off as int + stride as int <= buf.len()) by(nonlinear_arith)
                    requires dst_off == dst_idx as int * stride, dst_off + stride <= new_bytes as int,
                        new_bytes as int <= buf.len(), stride > 0;
                assert(0 <= inc_idx as int * stride as int
                    && (inc_idx as int + 1) * stride as int == inc_off as int + stride as int
                    && inc_off as int + stride as int <= inc.len()) by(nonlinear_arith)
                    requires inc_off == inc_idx as int * stride, inc_off + stride <= incoming_bytes as int,
                        incoming_bytes as int <= inc.len(), stride > 0;
                assert(entry_slice(buf@, stride as int, dst_idx as int)
                    =~= entry_slice(inc, stride as int, inc_idx as int)) by {
                    assert forall|off: int| 0 <= off < stride as int implies
                        entry_slice(buf@, stride as int, dst_idx as int)[off]
                            == entry_slice(inc, stride as int, inc_idx as int)[off] by {
                        let p = dst_off as int + off;
                        assert(buf@[p] == inc[inc_off as int + off]);
                    }
                }
                lemma_entry_slice_key(inc, buf@, kw as int, stride as int, inc_idx as int, dst_idx as int);
                assert forall|k: int| wi <= k < new_count implies
                    #[trigger] entry_slice(buf@, stride as int, k) == entry_slice(mid, stride as int, k) by {
                    assert(0 <= (k * stride as int)
                        && (k * stride as int) < ((k + 1) * stride as int)
                        && (k * stride as int) >= (wi as int * stride as int)
                        && ((k + 1) * stride as int) <= new_bytes as int) by(nonlinear_arith)
                        requires wi <= k < new_count, new_count as int * stride == new_bytes as int, stride > 0;
                    assert(dst_off + stride == wi as int * stride as int) by(nonlinear_arith)
                        requires dst_idx + 1 == wi, dst_off == dst_idx as int * stride;
                    assert(entry_slice(buf@, stride as int, k) =~= entry_slice(mid, stride as int, k));
                }
                assert forall|k: int| wi <= k < new_count implies
                    #[trigger] entry_key(buf@, kw as int, stride as int, k)
                        == entry_key(mid, kw as int, stride as int, k) by {
                    assert((k + 1) * stride as int <= new_bytes as int) by(nonlinear_arith)
                        requires k < new_count, new_count as int * stride == new_bytes as int, stride > 0;
                    lemma_entry_slice_key(mid, buf@, kw as int, stride as int, k, k);
                }
                assert forall|a: int, b: int| dst_idx <= a < b < new_count implies
                    lex_less(
                        #[trigger] entry_key(buf@, kw as int, stride as int, a),
                        #[trigger] entry_key(buf@, kw as int, stride as int, b),
                    ) by {
                    if a == dst_idx as int {
                        if b == wi as int {
                            assert(lex_less(
                                entry_key(inc, kw as int, stride as int, inc_idx as int),
                                entry_key(mid, kw as int, stride as int, wi as int),
                            ));
                        } else {
                            lex_transitive(
                                entry_key(inc, kw as int, stride as int, inc_idx as int),
                                entry_key(mid, kw as int, stride as int, wi as int),
                                entry_key(mid, kw as int, stride as int, b),
                            );
                        }
                    }
                }
                if oi > 0 {
                    // Since !take_old and ord != Equal, ord == Less, so old_key(oi - 1) < inc_key(inc_idx).
                    lex_antisymmetric(
                        entry_key(old_buf, kw as int, stride as int, oi as int - 1),
                        entry_key(inc, kw as int, stride as int, inc_idx as int),
                    );
                }
                if inc_idx > 0 {
                    assert(lex_less(
                        entry_key(inc, kw as int, stride as int, inc_idx as int - 1),
                        entry_key(inc, kw as int, stride as int, inc_idx as int),
                    ));
                }
                let prev_spec = merge_entries_spec(old_buf, oi as nat, inc, ii as nat, kw as int, stride as int);
                let next_spec = merge_entries_spec(old_buf, oi as nat, inc, inc_idx as nat, kw as int, stride as int);
                if oi == 0 {
                    assert(prev_spec =~= next_spec.push(entry_slice(inc, stride as int, inc_idx as int)));
                } else {
                    assert(!lex_less(
                        entry_key(inc, kw as int, stride as int, inc_idx as int),
                        entry_key(old_buf, kw as int, stride as int, oi as int - 1),
                    ));
                    assert(prev_spec == next_spec.push(entry_slice(inc, stride as int, inc_idx as int)));
                }
                let old_suf = Seq::new((new_count - wi) as nat, |k: int| entry_slice(mid, stride as int, wi as int + k));
                let new_suf = Seq::new((new_count - dst_idx) as nat, |k: int| entry_slice(buf@, stride as int, dst_idx as int + k));
                assert(new_suf =~= seq![entry_slice(inc, stride as int, inc_idx as int)] + old_suf);
                assert(next_spec + new_suf =~= prev_spec + old_suf);
            }
            ii = inc_idx;
            wi = dst_idx;
        }
    }

    // At loop exit: ii == 0 and wi == oi. The untouched prefix buf[0..oi*stride] equals old_buf[0..oi*stride].
    proof {
        assert(ii == 0 && wi == oi);
        let pref = merge_entries_spec(old_buf, oi as nat, inc, 0nat, kw as int, stride as int);
        assert(pref == Seq::new(oi as nat, |k: int| entry_slice(old_buf, stride as int, k)));
        let suf = Seq::new((new_count - wi) as nat, |k: int| entry_slice(buf@, stride as int, wi as int + k));
        assert(expected == pref + suf);
        assert forall|k: int| 0 <= k < new_count implies
            #[trigger] entry_slice(buf@, stride as int, k) == expected[k] by {
            if k < oi {
                assert(0 <= (k * stride as int)
                    && (k * stride as int) < ((k + 1) * stride as int)
                    && ((k + 1) * stride as int) <= (oi as int * stride as int)) by(nonlinear_arith)
                    requires 0 <= k < oi, stride > 0;
                assert(entry_slice(buf@, stride as int, k) =~= entry_slice(old_buf, stride as int, k));
                assert(expected[k] == pref[k]);
            } else {
                assert(expected[k] == suf[k - wi as int]);
            }
        }
        assert forall|k: int| 0 <= k < oi implies
            #[trigger] entry_key(buf@, kw as int, stride as int, k)
                == entry_key(old_buf, kw as int, stride as int, k) by {
            assert((k + 1) * stride as int <= oi as int * stride as int) by(nonlinear_arith)
                requires k < oi, stride > 0;
            assert(oi as int * stride as int <= old_bytes as int) by(nonlinear_arith)
                requires oi <= old_count, old_count as int * stride as int == old_bytes as int, stride > 0;
            lemma_entry_slice_key(old_buf, buf@, kw as int, stride as int, k, k);
        }
        assert forall|a: int, b: int| 0 <= a < b < new_count implies
            lex_less(
                #[trigger] entry_key(buf@, kw as int, stride as int, a),
                #[trigger] entry_key(buf@, kw as int, stride as int, b),
            ) by {
            if b < oi {
                // Both in untouched old prefix.
            } else if a >= oi {
                // Both in merged suffix.
            } else {
                // a < oi <= b: old_key(a) <= old_key(oi - 1) < buf_key(wi) <= buf_key(b).
                if a < oi as int - 1 {
                    lex_transitive(
                        entry_key(old_buf, kw as int, stride as int, a),
                        entry_key(old_buf, kw as int, stride as int, oi as int - 1),
                        entry_key(buf@, kw as int, stride as int, wi as int),
                    );
                }
                if b > wi as int {
                    lex_transitive(
                        entry_key(buf@, kw as int, stride as int, a),
                        entry_key(buf@, kw as int, stride as int, wi as int),
                        entry_key(buf@, kw as int, stride as int, b),
                    );
                }
            }
        }
    }
    Ok(new_count)
}

}
