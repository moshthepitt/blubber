//! Checked, overlap-safe moves with an exact destination footprint.

use crate::{Error, ErrorKind, Result, Span};
use vstd::prelude::*;

/// Expands to a 256-byte or 1,792-byte zero-initialized array literal so Verus keeps `no_unwind`
/// without calling `vstd::array::array_fill_for_copy_types`.
macro_rules! zero_array_256 {
    () => {
        zero_array_256!(@4 0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    };
    (@4 $($z:expr),*) => {
        zero_array_256!(@16 $($z,)* $($z,)* $($z,)* $($z),*)
    };
    (@16 $($z:expr),*) => {
        [$($z,)* $($z,)* $($z,)* $($z),*]
    };
}

macro_rules! zero_array_1792 {
    () => {
        zero_array_1792!(@4 0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    };
    (@4 $($z:expr),*) => {
        zero_array_1792!(@16 $($z,)* $($z,)* $($z,)* $($z),*)
    };
    (@16 $($z:expr),*) => {
        zero_array_1792!(@64 $($z,)* $($z,)* $($z,)* $($z),*)
    };
    (@64 $($z:expr),*) => {
        [$($z,)* $($z,)* $($z,)* $($z,)* $($z,)* $($z,)* $($z),*]
    };
}

verus! {

/// Exact move acceptance in both the wire address space and the supplied slice.
pub open spec fn move_fits(len: int, src: Span, dst: u32) -> bool {
    &&& src.start <= src.end
    &&& src.end <= len
    &&& dst as int + (src.end as int - src.start) <= u32::MAX
    &&& dst as int + (src.end as int - src.start) <= len
}

/// Ordered classification of an invalid source or destination region.
pub open spec fn move_error(len: int, src: Span, dst: u32) -> Error {
    if src.start > src.end {
        Error::Fault { kind: ErrorKind::InvalidBoundary, offset: src.start }
    } else if src.end > len {
        Error::Fault { kind: ErrorKind::Truncated, offset: src.start }
    } else if dst as int + (src.end as int - src.start) > u32::MAX {
        Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: dst }
    } else {
        Error::Fault { kind: ErrorKind::Truncated, offset: dst }
    }
}

/// Every destination byte equals its corresponding byte in the original source.
pub open spec fn move_old_source(
    before: Seq<u8>, after: Seq<u8>, src: Span, dst: u32,
) -> bool {
    forall|i: int| dst <= i < dst as int + (src.end as int - src.start)
        ==> after[i] == before[src.start as int + (i - dst)]
}

/// The length and all bytes outside the destination region remain unchanged.
pub open spec fn move_frame(
    before: Seq<u8>, after: Seq<u8>, src: Span, dst: u32,
) -> bool {
    &&& after.len() == before.len()
    &&& forall|i: int| 0 <= i < before.len()
        && !(dst <= i < dst as int + (src.end as int - src.start))
        ==> after[i] == before[i]
}

/// Invalid moves return the exact fault and preserve the complete supplied slice.
pub open spec fn move_no_write_on_error(
    result: Result<()>, before: Seq<u8>, after: Seq<u8>, src: Span, dst: u32,
) -> bool {
    match result {
        Ok(()) => move_fits(before.len() as int, src, dst),
        Err(error) => !move_fits(before.len() as int, src, dst)
            && error == move_error(before.len() as int, src, dst) && after == before,
    }
}

/// Copies `count` bytes between non-overlapping regions via `split_at_mut`.
#[inline(always)]
fn copy_disjoint(bytes: &mut [u8], src: usize, dst: usize, count: usize)
    requires
        src as int + count <= old(bytes).len(),
        dst as int + count <= old(bytes).len(),
        src as int + count <= dst || dst as int + count <= src,
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() ==> final(bytes)@[p] ==
            if dst <= p < dst as int + count { old(bytes)@[src + p - dst] }
            else { old(bytes)@[p] },
    no_unwind
{
    let ghost before = bytes@;
    if src < dst {
        let (left, right) = bytes.split_at_mut(dst);
        let (_, source) = left.split_at(src);
        let (source, _) = source.split_at(count);
        let (destination, _) = right.split_at_mut(count);
        crate::encode::encode_bytes(source, destination);
        proof {
            assert forall|p: int| 0 <= p < before.len() implies bytes@[p] ==
                if dst <= p < dst as int + count { before[src + p - dst] } else { before[p] }
            by {
                if dst <= p < dst as int + count {
                    assert(destination@[p - dst] == source@[p - dst]);
                }
            }
        }
    } else {
        let (left, right) = bytes.split_at_mut(src);
        let (_, destination) = left.split_at_mut(dst);
        let (destination, _) = destination.split_at_mut(count);
        let (source, _) = right.split_at(count);
        crate::encode::encode_bytes(source, destination);
        proof {
            assert forall|p: int| 0 <= p < before.len() implies bytes@[p] ==
                if dst <= p < dst as int + count { before[src + p - dst] } else { before[p] }
            by {
                if dst <= p < dst as int + count {
                    assert(destination@[p - dst] == source@[p - dst]);
                }
            }
        }
    }
}

/// Compact scratch window size for overlapping copies with small shift gaps.
const OVERLAP_CHUNK: u32 = 256;

/// Maximum strip count for bufferless overlapping copies before using the 256 B chunk path.
const STRIP_CUTOFF: u64 = 4;

/// Copies a complete temporary chunk before any destination write.
#[inline(always)]
fn copy_fixed_chunk(bytes: &mut [u8], src: usize, dst: usize, count: usize, chunk: &mut [u8])
    requires
        count <= old(chunk).len(),
        src as int + count <= old(bytes).len(),
        dst as int + count <= old(bytes).len(),
    ensures
        final(chunk).len() == old(chunk).len(),
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() ==> final(bytes)@[p] ==
            if dst <= p < dst as int + count { old(bytes)@[src + p - dst] }
            else { old(bytes)@[p] },
    no_unwind
{
    let ghost before = bytes@;
    let (_, source) = bytes.split_at(src);
    let (source, _) = source.split_at(count);
    let (chunk_dst, _) = chunk.split_at_mut(count);
    crate::encode::encode_bytes(source, chunk_dst);
    let (_, tail) = bytes.split_at_mut(dst);
    let (destination, _) = tail.split_at_mut(count);
    let (chunk_src, _) = chunk.split_at_mut(count);
    crate::encode::encode_bytes(chunk_src, destination);
    proof {
        assert forall|p: int| 0 <= p < before.len() implies bytes@[p] ==
            if dst <= p < dst as int + count { before[src + p - dst] } else { before[p] }
        by {
            if dst <= p < dst as int + count {
                assert(destination@[p - dst] == chunk_src@[p - dst]);
                assert(chunk_src@[p - dst] == source@[p - dst]);
            }
        }
    }
}

/// Copies overlapping regions chunk-by-chunk through a caller-supplied scratch buffer.
#[inline(always)]
fn move_overlap_chunk(bytes: &mut [u8], src_start: u32, dst: u32, len: u32, chunk: &mut [u8])
    requires
        len > 0,
        old(chunk).len() > 0,
        old(chunk).len() <= u32::MAX,
        src_start as int + len <= old(bytes).len(),
        dst as int + len <= old(bytes).len(),
        src_start as int + len <= u32::MAX,
        dst as int + len <= u32::MAX,
    ensures
        final(chunk).len() == old(chunk).len(),
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() ==> final(bytes)@[p] ==
            if dst <= p < dst as int + len { old(bytes)@[src_start + p - dst] }
            else { old(bytes)@[p] },
    no_unwind
{
    let ghost end = dst + len;
    let ghost before = bytes@;
    let cap = chunk.len() as u32;
    let mut copied = 0u32;
    if dst <= src_start {
        while copied < len
            invariant copied <= len, src_start as int + len <= bytes.len(),
                end == dst as int + len, end <= bytes.len(), bytes.len() == before.len(),
                src_start as int + len <= u32::MAX, end <= u32::MAX,
                cap > 0, cap == chunk.len(),
                dst <= src_start,
                forall|p: int| 0 <= p < before.len() ==> bytes@[p] ==
                    if dst <= p < dst as int + copied { before[src_start + p - dst] }
                    else { before[p] },
            decreases len - copied,
        {
            let rem = len - copied;
            let count = if rem >= cap { cap } else { rem };
            copy_fixed_chunk(
                bytes,
                src_start as usize + copied as usize,
                dst as usize + copied as usize,
                count as usize,
                chunk,
            );
            copied += count;
        }
    } else {
        while copied < len
            invariant copied <= len, src_start as int + len <= bytes.len(),
                end == dst as int + len, end <= bytes.len(), bytes.len() == before.len(),
                src_start as int + len <= u32::MAX, end <= u32::MAX,
                cap > 0, cap == chunk.len(),
                dst > src_start,
                forall|p: int| 0 <= p < before.len() ==> bytes@[p] ==
                    if end - copied <= p < end { before[src_start + p - dst] }
                    else { before[p] },
            decreases len - copied,
        {
            let rem = len - copied;
            let count = if rem >= cap { cap } else { rem };
            let offset = rem - count;
            copy_fixed_chunk(
                bytes,
                src_start as usize + offset as usize,
                dst as usize + offset as usize,
                count as usize,
                chunk,
            );
            copied += count;
        }
    }
}

/// Copies overlapping regions in 256-byte chunks in its own compact stack frame.
#[inline(never)]
fn move_overlap_256(bytes: &mut [u8], src_start: u32, dst: u32, len: u32)
    requires
        len > 0,
        src_start as int + len <= old(bytes).len(),
        dst as int + len <= old(bytes).len(),
        src_start as int + len <= u32::MAX,
        dst as int + len <= u32::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() ==> final(bytes)@[p] ==
            if dst <= p < dst as int + len { old(bytes)@[src_start + p - dst] }
            else { old(bytes)@[p] },
    no_unwind
{
    let mut chunk: [u8; 256] = zero_array_256!();
    move_overlap_chunk(bytes, src_start, dst, len, &mut chunk);
}

/// Copies large overlapping regions in 1,792-byte chunks in its own leaf stack frame
/// (keeps caller stack frames unchanged while cutting syscall overhead ~7x on multi-KiB shifts).
#[inline(never)]
fn move_overlap_1792(bytes: &mut [u8], src_start: u32, dst: u32, len: u32)
    requires
        len > 0,
        src_start as int + len <= old(bytes).len(),
        dst as int + len <= old(bytes).len(),
        src_start as int + len <= u32::MAX,
        dst as int + len <= u32::MAX,
    ensures
        final(bytes).len() == old(bytes).len(),
        forall|p: int| 0 <= p < old(bytes).len() ==> final(bytes)@[p] ==
            if dst <= p < dst as int + len { old(bytes)@[src_start + p - dst] }
            else { old(bytes)@[p] },
    no_unwind
{
    let mut chunk: [u8; 1792] = zero_array_1792!();
    move_overlap_chunk(bytes, src_start, dst, len, &mut chunk);
}

/// Copies `[src.start, src.end)` to `dst`, allowing arbitrary overlap.
///
/// The destination receives the original source bytes. Only the destination
/// region may change; source bytes outside it are preserved, without clearing.
///
/// Checks source ordering (`InvalidBoundary`), source containment (`Truncated`),
/// destination wire-end overflow (`ArithmeticOverflow`), then destination
/// containment (`Truncated`). Source faults identify `src.start`; destination
/// faults identify `dst`. Every error preserves the entire supplied slice.
///
/// Empty moves still check both positions. An empty move at the slice end is
/// valid. No alignment is required, and the slice length need not fit `u32`.
#[inline(never)]
pub fn move_bytes(bytes: &mut [u8], src: Span, dst: u32) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => move_old_source(old(bytes)@, final(bytes)@, src, dst)
                && move_frame(old(bytes)@, final(bytes)@, src, dst),
            Err(_) => true,
        },
        move_no_write_on_error(result, old(bytes)@, final(bytes)@, src, dst),
    no_unwind
{
    if src.start > src.end {
        return Err(Error::new(ErrorKind::InvalidBoundary, src.start));
    }
    if src.end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, src.start));
    }
    let len = src.end - src.start;
    let end = match dst.checked_add(len) {
        Some(end) => end,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, dst)),
    };
    if end as usize > bytes.len() {
        return Err(Error::new(ErrorKind::Truncated, dst));
    }
    if len == 0 || dst == src.start { return Ok(()); }
    let ghost before = bytes@;
    let (low, high) = if dst < src.start { (dst, src.start) } else { (src.start, dst) };
    let gap = high - low;
    if gap >= len {
        copy_disjoint(bytes, src.start as usize, dst as usize, len as usize);
    } else if gap >= OVERLAP_CHUNK || (len as u64) <= (gap as u64) * STRIP_CUTOFF {
        let mut copied = 0u32;
        if dst < src.start {
            while copied < len
                invariant copied <= len, src.start <= src.end <= bytes.len(),
                    len == src.end - src.start, end == dst as int + len,
                    end <= bytes.len(), bytes.len() == before.len(),
                    dst < src.start, gap == src.start - dst, gap >= 1,
                    forall|p: int| 0 <= p < before.len() ==> bytes@[p] ==
                        if dst <= p < dst as int + copied { before[src.start + p - dst] }
                        else { before[p] },
                decreases len - copied,
            {
                let rem = len - copied;
                let strip = if rem <= gap { rem } else { gap };
                copy_disjoint(
                    bytes,
                    (src.start + copied) as usize,
                    (dst + copied) as usize,
                    strip as usize,
                );
                copied += strip;
            }
        } else {
            while copied < len
                invariant copied <= len, src.start <= src.end <= bytes.len(),
                    len == src.end - src.start, end == dst as int + len,
                    end <= bytes.len(), bytes.len() == before.len(),
                    dst > src.start, gap == dst - src.start, gap >= 1,
                    forall|p: int| 0 <= p < before.len() ==> bytes@[p] ==
                        if end - copied <= p < end { before[src.start + p - dst] }
                        else { before[p] },
                decreases len - copied,
            {
                let rem = len - copied;
                let strip = if rem <= gap { rem } else { gap };
                let offset = rem - strip;
                copy_disjoint(
                    bytes,
                    (src.start + offset) as usize,
                    (dst + offset) as usize,
                    strip as usize,
                );
                copied += strip;
            }
        }
    } else if len >= 1024 {
        move_overlap_1792(bytes, src.start, dst, len);
    } else {
        move_overlap_256(bytes, src.start, dst, len);
    }
    Ok(())
}

/// A captured chunk exposes the original source and the complete outside frame.
proof fn chunk_capture_contract(before: Seq<u8>, after: Seq<u8>, src: int, dst: int, count: int)
    requires 0 <= count <= 256, 0 <= src, src + count <= before.len(),
        0 <= dst, dst + count <= before.len(), after.len() == before.len(),
        forall|p: int| 0 <= p < before.len() ==> after[p] ==
            if dst <= p < dst + count { before[src + p - dst] } else { before[p] },
    ensures after.subrange(dst, dst + count) == before.subrange(src, src + count),
        forall|p: int| 0 <= p < before.len() && !(dst <= p < dst + count) ==> after[p] == before[p],
{
    assert(after.subrange(dst, dst + count) =~= before.subrange(src, src + count));
}

/// Gateway acceptance is exact, including unchanged bytes on every error.
proof fn mover_gateway_contract(result: Result<()>, before: Seq<u8>, after: Seq<u8>, src: Span, dst: u32)
    requires move_no_write_on_error(result, before, after, src, dst),
        result.is_ok() ==> move_old_source(before, after, src, dst) && move_frame(before, after, src, dst),
    ensures result.is_ok() == move_fits(before.len() as int, src, dst),
        result.is_err() ==> after == before,
        result.is_ok() ==> after.len() == before.len() &&
            forall|p: int| 0 <= p < before.len() ==> after[p] ==
                if dst <= p < dst as int + src.end - src.start { before[src.start + p - dst] }
                else { before[p] },
{
}

/// Concrete overlap, strip, chunk, and error witnesses for the executable mover.
#[cfg(verus_only)]
fn word_move_witness()
    ensures true,
    no_unwind
{
    let mut bytes = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
        12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23];
    let ghost right = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 1, end: 18 }, 3);
    proof {
        mover_gateway_contract(result, right, bytes@, Span { start: 1, end: 18 }, 3);
        chunk_capture_contract(right, bytes@, 1, 3, 17);
    }
    assert(result.is_ok());
    assert(bytes@[3] == 1 && bytes@[19] == 17 && bytes@[2] == 2 && bytes@[20] == 20);
    let ghost left = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 3, end: 20 }, 1);
    proof { mover_gateway_contract(result, left, bytes@, Span { start: 3, end: 20 }, 1); }
    assert(result.is_ok());
    assert(bytes@[1] == 1 && bytes@[17] == 17 && bytes@[0] == 0 && bytes@[18] == 16);
    let ghost strip_fwd = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 6, end: 18 }, 2);
    assert(result.is_ok());
    assert(move_old_source(strip_fwd, bytes@, Span { start: 6, end: 18 }, 2));
    assert(move_frame(strip_fwd, bytes@, Span { start: 6, end: 18 }, 2));
    let ghost strip_bwd = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 2, end: 14 }, 6);
    assert(result.is_ok());
    assert(move_old_source(strip_bwd, bytes@, Span { start: 2, end: 14 }, 6));
    assert(move_frame(strip_bwd, bytes@, Span { start: 2, end: 14 }, 6));
    let ghost before_error = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 0, end: 8 }, u32::MAX);
    proof { mover_gateway_contract(result, before_error, bytes@, Span { start: 0, end: 8 }, u32::MAX); }
    assert(result.is_err() && bytes@ == before_error);
    let result = move_bytes(&mut bytes, Span { start: 24, end: 24 }, 24);
    assert(result.is_ok() && bytes@ == before_error);
}

#[cfg(test)]
#[inline(always)]
pub(crate) fn move_bytes_prefer_large(bytes: &mut [u8], src: Span, dst: u32) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => move_old_source(old(bytes)@, final(bytes)@, src, dst)
                && move_frame(old(bytes)@, final(bytes)@, src, dst),
            Err(_) => true,
        },
        move_no_write_on_error(result, old(bytes)@, final(bytes)@, src, dst),
    no_unwind
{
    move_bytes(bytes, src, dst)
}

}

#[cfg(all(test, not(verus_only)))]
mod prefer_large_tests {
    use super::{move_bytes_prefer_large, Span};

    fn fill_pattern(buf: &mut [u8]) {
        for (i, byte) in buf.iter_mut().enumerate() {
            *byte = ((i.wrapping_mul(37)) ^ (i >> 5) ^ 0x5a) as u8;
        }
    }

    #[test]
    fn move_bytes_prefer_large_rightward_and_leftward_match_naive() {
        let cases: &[(u32, u32, u32)] = &[
            (64, 64 + 1_792, 64 + 64),
            (64 + 64, 64 + 64 + 1_792, 64),
            (64, 64 + 3_072, 64 + 512),
            (100, 100 + 5_115, 100 + 1_023),
            (100, 100 + 7_000, 100 + 16),
            (100 + 1_023, 100 + 1_023 + 5_115, 100),
            (100 + 16, 100 + 16 + 7_000, 100),
            (16, 1_024, 0),
        ];

        for &(start, end, dst) in cases {
            let buf_len = if end == 1_024 && start == 16 && dst == 0 {
                1_024
            } else {
                8_192
            };
            let mut actual = [0u8; 8_192];
            fill_pattern(&mut actual[..buf_len]);
            let mut expected = actual;
            expected[..buf_len].copy_within(start as usize..end as usize, dst as usize);

            move_bytes_prefer_large(&mut actual[..buf_len], Span { start, end }, dst).unwrap();
            assert_eq!(&actual[..buf_len], &expected[..buf_len]);
        }
    }
}
