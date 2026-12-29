//! Checked, overlap-safe moves with an exact destination footprint.

use crate::{Error, ErrorKind, Result, Span};
use vstd::prelude::*;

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
#[inline]
pub fn move_bytes(bytes: &mut [u8], src: Span, dst: u32) -> (result: Result<()>)
    ensures
        match result {
            Ok(()) => move_old_source(old(bytes)@, final(bytes)@, src, dst)
                && move_frame(old(bytes)@, final(bytes)@, src, dst),
            Err(_) => true,
        },
        move_no_write_on_error(result, old(bytes)@, final(bytes)@, src, dst),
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
    if len == 0 || dst == src.start {
        return Ok(());
    }
    bytes.copy_within(src.start as usize..src.end as usize, dst as usize);
    Ok(())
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

/// Concrete overlap, disjoint, empty, and error witnesses for the executable mover.
#[cfg(verus_only)]
fn word_move_witness()
    ensures true,
{
    let mut bytes = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
        12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23];
    let ghost right = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 1, end: 18 }, 3);
    proof { mover_gateway_contract(result, right, bytes@, Span { start: 1, end: 18 }, 3); }
    assert(result.is_ok());
    assert(bytes@[3] == 1 && bytes@[19] == 17 && bytes@[2] == 2 && bytes@[20] == 20);
    let ghost left = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 3, end: 20 }, 1);
    proof { mover_gateway_contract(result, left, bytes@, Span { start: 3, end: 20 }, 1); }
    assert(result.is_ok());
    assert(bytes@[1] == 1 && bytes@[17] == 17 && bytes@[0] == 0 && bytes@[18] == 16);
    let ghost before_error = bytes@;
    let result = move_bytes(&mut bytes, Span { start: 0, end: 8 }, u32::MAX);
    proof { mover_gateway_contract(result, before_error, bytes@, Span { start: 0, end: 8 }, u32::MAX); }
    assert(result.is_err() && bytes@ == before_error);
    let result = move_bytes(&mut bytes, Span { start: 24, end: 24 }, 24);
    assert(result.is_ok() && bytes@ == before_error);
}

}

#[cfg(all(test, not(verus_only)))]
mod move_tests {
    use super::{move_bytes, Span};

    fn fill_pattern(buf: &mut [u8]) {
        for (i, byte) in buf.iter_mut().enumerate() {
            *byte = ((i.wrapping_mul(37)) ^ (i >> 5) ^ 0x5a) as u8;
        }
    }

    #[test]
    fn move_bytes_large_rightward_and_leftward_match_copy_within() {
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

            move_bytes(&mut actual[..buf_len], Span { start, end }, dst).unwrap();
            assert_eq!(&actual[..buf_len], &expected[..buf_len]);
        }
    }
}
