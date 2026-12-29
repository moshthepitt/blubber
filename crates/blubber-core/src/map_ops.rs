//! Verified sorted-map batch mutation primitive (`remove_sorted_fixed_entries`).

use crate::error::{Error, ErrorKind, Result};
use crate::moves::move_bytes;
#[cfg(verus_only)]
use crate::search::lex_less;
use crate::words::Span;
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

}
