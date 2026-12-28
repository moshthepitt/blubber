//! UTF-8 byte validation against canonical Unicode scalar encodings.

use crate::{Error, ErrorKind, Result};
use vstd::prelude::*;

verus! {

/// Canonical encoding of one scalar, specified by byte prefixes and its value.
///
/// The weighted sums remove byte prefixes from [RFC 3629, section 3]'s table.
/// Minimal values exclude overlong forms; U+D800..=U+DFFF are not scalars.
///
/// [RFC 3629, section 3]: https://www.rfc-editor.org/rfc/rfc3629.html#section-3
pub open spec fn scalar_encoding(bytes: Seq<u8>, start: int, end: int) -> bool {
    0 <= start < end <= bytes.len() && if end - start == 1 { bytes[start] <= 0x7f }
        else if end - start == 2 {
            let a = bytes[start] as int;
            let b = bytes[start + 1] as int;
            let value = 64 * (a - 0xc0) + (b - 0x80);
            0xc0 <= a <= 0xdf && 0x80 <= b <= 0xbf && 0x80 <= value <= 0x7ff
        } else if end - start == 3 {
            let a = bytes[start] as int;
            let b = bytes[start + 1] as int;
            let c = bytes[start + 2] as int;
            let value = 4096 * (a - 0xe0) + 64 * (b - 0x80) + (c - 0x80);
            0xe0 <= a <= 0xef && 0x80 <= b <= 0xbf && 0x80 <= c <= 0xbf
                && 0x800 <= value <= 0xffff && !(0xd800 <= value <= 0xdfff)
        } else if end - start == 4 {
            let a = bytes[start] as int;
            let b = bytes[start + 1] as int;
            let c = bytes[start + 2] as int;
            let d = bytes[start + 3] as int;
            let value = 262144 * (a - 0xf0) + 4096 * (b - 0x80)
                + 64 * (c - 0x80) + (d - 0x80);
            0xf0 <= a <= 0xf7 && 0x80 <= b <= 0xbf && 0x80 <= c <= 0xbf
                && 0x80 <= d <= 0xbf && 0x10000 <= value <= 0x10ffff
        } else { false }
}

/// Width indicated by a leading byte; scalar validity separately rejects it.
pub open spec fn scalar_width(first: u8) -> int {
    if first <= 0x7f { 1 } else if first <= 0xdf { 2 }
    else if first <= 0xef { 3 } else { 4 }
}

/// The complete suffix consists of canonical scalar encodings.
pub open spec fn utf8_valid(bytes: Seq<u8>, at: int) -> bool
    decreases bytes.len() - at,
{
    if !(0 <= at <= bytes.len()) { false }
    else if at == bytes.len() { true }
    else {
        let end = at + scalar_width(bytes[at]);
        end <= bytes.len() && scalar_encoding(bytes, at, end) && utf8_valid(bytes, end)
    }
}

/// A prefix has a partition into canonical scalars, independent of the scan.
pub open spec fn scalar_prefix(bytes: Seq<u8>, end: int) -> bool
    decreases end,
{
    0 <= end <= bytes.len() && (end == 0 || exists|start: int| #[trigger]
        scalar_encoding(bytes, start, end) && 0 <= start < end && scalar_prefix(bytes, start))
}

/// Acceptance iff the entire wire-sized slice is UTF-8, with exact fault framing.
pub open spec fn utf8_iff(result: Result<()>, bytes: Seq<u8>) -> bool {
    result.is_ok() == (bytes.len() <= u32::MAX && utf8_valid(bytes, 0))
        && match result {
            Ok(()) => true,
            Err(error) => if bytes.len() > u32::MAX {
                error == (Error::Fault { kind: ErrorKind::ArithmeticOverflow, offset: u32::MAX })
            } else {
                match error {
                    Error::Fault { kind: ErrorKind::InvalidUtf8, offset } =>
                        offset < bytes.len() && scalar_prefix(bytes, offset as int)
                        && !scalar_encoding(bytes, offset as int,
                            offset as int + scalar_width(bytes[offset as int])),
                    _ => false,
                }
            },
        }
}

// LLVM lowers the explicit byte assembly to an unaligned word load on SBF.
// The same safe body is proved; there is no platform UTF-8 assumption.
#[inline(always)]
fn ascii8(bytes:&[u8],at:usize)->(result:bool)
    requires at+8<=bytes.len(),
    ensures result == (forall|i:int| at<=i<at+8 ==> #[trigger] bytes@[i]<=0x7f),
    no_unwind
{
    let (_, tail) = bytes.split_at(at);
    let (chunk, _) = tail.split_at(8);
    let word=crate::words::key_word64(chunk);
    let ascii=word & 0x8080808080808080u64 == 0;
    proof {
        vstd::bytes::lemma_auto_spec_u64_to_from_le_bytes();
        vstd::bytes::spec_u64_to_le_bytes_to_open(word);
        assert(vstd::bytes::spec_u64_to_le_bytes_open(word)==chunk@);
        assert((word & 0x8080808080808080u64 == 0) == (
            (word & 0xff) as u8<=0x7f && ((word>>8)&0xff) as u8<=0x7f
            && ((word>>16)&0xff) as u8<=0x7f && ((word>>24)&0xff) as u8<=0x7f
            && ((word>>32)&0xff) as u8<=0x7f && ((word>>40)&0xff) as u8<=0x7f
            && ((word>>48)&0xff) as u8<=0x7f && ((word>>56)&0xff) as u8<=0x7f
        )) by(bit_vector);
        if ascii {
            assert forall|i:int| at<=i<at+8 implies #[trigger] bytes@[i]<=0x7f by {
                assert(chunk@[i-at]<=0x7f);
            }
        }
    }
    ascii
}

/// Every ASCII byte is a complete one-byte UTF-8 scalar.
pub(crate) proof fn ascii_valid(bytes:Seq<u8>)
    requires forall|i:int| 0<=i<bytes.len() ==> #[trigger] bytes[i]<=0x7f,
    ensures utf8_valid(bytes,0),
{
    ascii_run(bytes,0,bytes.len() as int);
}

proof fn ascii_run(bytes:Seq<u8>,at:int,end:int)
    requires 0<=at<=end<=bytes.len(), scalar_prefix(bytes,at),
        forall|i:int| at<=i<end ==> #[trigger] bytes[i]<=0x7f,
    ensures scalar_prefix(bytes,end), utf8_valid(bytes,at)==utf8_valid(bytes,end),
    decreases end-at,
{
    if at<end {
        reveal_with_fuel(utf8_valid,2);
        assert(scalar_encoding(bytes,at,at+1));
        assert(scalar_prefix(bytes,at+1));
        ascii_run(bytes,at+1,end);
    }
}

/// Checks an entire parent-delimited string without constructing a string reference.
///
/// Accepts canonical UTF-8, including empty strings, NUL, BOM and noncharacters.
/// Rejects overlong forms, surrogates, values above U+10FFFF, stray continuation
/// bytes, and incomplete scalars. `InvalidUtf8` identifies the leading byte of
/// the first invalid sequence, as `core::str::from_utf8`'s `valid_up_to()` does.
/// A length above `u32::MAX` returns `ArithmeticOverflow` with `NO_OFFSET` first.
/// Uses constant space, no allocation or unsafe code, and at most one byte scan.
#[inline(always)]
pub fn validate_utf8(bytes: &[u8]) -> (result: Result<()>)
    ensures utf8_iff(result, bytes@),
    no_unwind
{
    if bytes.len()==8 && ascii8(bytes,0) {
        proof {ascii_run(bytes@,0,8);}
        return Ok(());
    }
    validate_utf8_inner(bytes)
}

fn validate_utf8_inner(bytes: &[u8]) -> (result: Result<()>)
    ensures utf8_iff(result, bytes@),
    no_unwind
{
    if bytes.len() > u32::MAX as usize {
        return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET));
    }
    let mut at = 0usize;
    while at < bytes.len()
        invariant
            at <= bytes.len() <= u32::MAX,
            utf8_valid(bytes@, 0) == utf8_valid(bytes@, at as int),
            scalar_prefix(bytes@, at as int),
        decreases bytes.len() - at,
    {
        if bytes.len()-at>=8 && ascii8(bytes,at) {
            proof { ascii_run(bytes@,at as int,at+8); }
            at+=8;
            continue;
        }
        let first = bytes[at];
        let (width, lower, upper): (usize, u8, u8) = match first {
            0x00..=0x7f => (1, 0x80, 0xbf),
            0xc2..=0xdf => (2, 0x80, 0xbf),
            0xe0 => (3, 0xa0, 0xbf),
            0xe1..=0xec | 0xee..=0xef => (3, 0x80, 0xbf),
            0xed => (3, 0x80, 0x9f),
            0xf0 => (4, 0x90, 0xbf),
            0xf1..=0xf3 => (4, 0x80, 0xbf),
            0xf4 => (4, 0x80, 0x8f),
            _ => return Err(Error::new(ErrorKind::InvalidUtf8, at as u32)),
        };
        // Subtract before adding: even a maximum wire-sized slice cannot wrap.
        if bytes.len() - at < width {
            return Err(Error::new(ErrorKind::InvalidUtf8, at as u32));
        }
        if width > 1 && (bytes[at + 1] < lower || bytes[at + 1] > upper) {
            return Err(Error::new(ErrorKind::InvalidUtf8, at as u32));
        }
        if width > 2 && (bytes[at + 2] < 0x80 || bytes[at + 2] > 0xbf) {
            return Err(Error::new(ErrorKind::InvalidUtf8, at as u32));
        }
        if width > 3 && (bytes[at + 3] < 0x80 || bytes[at + 3] > 0xbf) {
            return Err(Error::new(ErrorKind::InvalidUtf8, at as u32));
        }
        proof {
            assert(scalar_encoding(bytes@, at as int, at as int + width));
            assert(scalar_prefix(bytes@, at as int + width)) by {
                reveal_with_fuel(scalar_prefix, 2);
                assert(exists|start: int| 0 <= start < at + width
                    && scalar_encoding(bytes@, start, at as int + width)
                    && scalar_prefix(bytes@, start));
            }
        }
        at += width;
    }
    Ok(())
}

/// Whether a byte is not a UTF-8 continuation byte (`0x80..=0xBF`).
pub open spec fn is_utf8_boundary_byte(b: u8) -> bool {
    (b & 0xC0u8) != 0x80u8
}

/// Whether `pos` is a valid UTF-8 scalar boundary position within `payload`.
pub open spec fn boundary_in_payload(payload: Seq<u8>, pos: int) -> bool {
    0 <= pos <= payload.len() && (pos == payload.len() || is_utf8_boundary_byte(payload[pos]))
}

proof fn continuation_byte_is_masked(b: u8)
    requires 0x80u8 <= b <= 0xbfu8,
    ensures (b & 0xC0u8) == 0x80u8,
{
    assert((b & 0xC0u8) == 0x80u8) by(bit_vector)
        requires 0x80u8 <= b <= 0xbfu8;
}

proof fn utf8_valid_subrange_shift(bytes: Seq<u8>, k: int)
    requires 0 <= k <= bytes.len(),
    ensures utf8_valid(bytes, k) == utf8_valid(bytes.subrange(k, bytes.len() as int), 0),
    decreases bytes.len() - k,
{
    let sub = bytes.subrange(k, bytes.len() as int);
    if k == bytes.len() {
        assert(sub.len() == 0);
    } else {
        reveal_with_fuel(utf8_valid, 2);
        let w = scalar_width(bytes[k]);
        assert(sub[0] == bytes[k]);
        if k + w <= bytes.len() {
            assert(scalar_encoding(bytes, k, k + w) == scalar_encoding(sub, 0, w)) by {
                if w >= 1 { assert(sub[0] == bytes[k]); }
                if w >= 2 { assert(sub[1] == bytes[k + 1]); }
                if w >= 3 { assert(sub[2] == bytes[k + 2]); }
                if w >= 4 { assert(sub[3] == bytes[k + 3]); }
            }
            if scalar_encoding(bytes, k, k + w) {
                utf8_valid_subrange_shift(bytes, k + w);
                utf8_valid_subrange_shift(sub, w);
                assert(sub.subrange(w, sub.len() as int) =~= bytes.subrange(k + w, bytes.len() as int));
            }
        }
    }
}

/// Splitting a valid UTF-8 suffix at any non-continuation byte yields two valid UTF-8 regions.
pub proof fn utf8_boundary_split(bytes: Seq<u8>, at: int, pos: int)
    requires
        0 <= at <= pos <= bytes.len(),
        utf8_valid(bytes, at),
        boundary_in_payload(bytes, pos),
    ensures
        utf8_valid(bytes, pos),
        utf8_valid(bytes.subrange(at, pos), 0),
    decreases pos - at,
{
    let sub = bytes.subrange(at, pos);
    if at == pos {
        assert(sub.len() == 0);
    } else {
        reveal_with_fuel(utf8_valid, 2);
        let w = scalar_width(bytes[at]);
        let next = at + w;
        assert(next <= bytes.len());
        assert(scalar_encoding(bytes, at, next));
        assert(utf8_valid(bytes, next));
        if pos < next {
            // `pos` lies inside a multi-byte scalar, so `bytes[pos]` is a continuation byte.
            assert(0x80u8 <= bytes[pos] <= 0xbfu8);
            continuation_byte_is_masked(bytes[pos]);
            assert(false);
        }
        assert(next <= pos);
        utf8_boundary_split(bytes, next, pos);
        assert(sub[0] == bytes[at]);
        assert(scalar_encoding(sub, 0, w)) by {
            if w >= 1 { assert(sub[0] == bytes[at]); }
            if w >= 2 { assert(sub[1] == bytes[at + 1]); }
            if w >= 3 { assert(sub[2] == bytes[at + 2]); }
            if w >= 4 { assert(sub[3] == bytes[at + 3]); }
        }
        assert(sub.subrange(w, sub.len() as int) =~= bytes.subrange(next, pos));
        utf8_valid_subrange_shift(sub, w);
    }
}

/// Returns `true` iff `pos` is a UTF-8 character boundary within a valid UTF-8 slice.
#[allow(dead_code)]
#[inline(always)]
pub fn is_char_boundary(bytes: &[u8], pos: usize) -> (result: bool)
    ensures result == boundary_in_payload(bytes@, pos as int),
    no_unwind
{
    if pos > bytes.len() {
        false
    } else if pos == bytes.len() {
        true
    } else {
        (bytes[pos] & 0xC0) != 0x80
    }
}

/// Start offset of segment `seg` (`0 <= seg <= boundaries.len()`) in a chunk payload.
pub open spec fn chunk_segment_start(boundaries: Seq<u32>, seg: int) -> int
    recommends 0 <= seg <= boundaries.len(),
{
    if seg == 0 { 0 } else { boundaries[seg - 1] as int }
}

/// Exclusive end offset of segment `seg` (`0 <= seg <= boundaries.len()`) in a chunk payload.
pub open spec fn chunk_segment_end(payload_len: int, boundaries: Seq<u32>, seg: int) -> int
    recommends 0 <= seg <= boundaries.len(),
{
    if seg == boundaries.len() { payload_len } else { boundaries[seg] as int }
}

/// Exact acceptance predicate for [`validate_utf8_chunk_batched`].
pub open spec fn chunk_boundaries_valid(payload: Seq<u8>, boundaries: Seq<u32>) -> bool {
    &&& payload.len() <= u32::MAX
    &&& utf8_valid(payload, 0)
    &&& forall|i: int| 0 <= i < boundaries.len() ==> {
        let end = #[trigger] boundaries[i] as int;
        let prev = if i == 0 { 0int } else { boundaries[i - 1] as int };
        prev <= end && boundary_in_payload(payload, end)
    }
}

/// Validates a contiguous UTF-8 chunk payload once and checks every inner boundary.
///
/// Runs [`validate_utf8`] once on `payload`, then verifies that `boundaries` are
/// monotone within `0..=payload.len()` and that each inner boundary lands on a
/// UTF-8 character boundary (`end == payload.len() || (payload[end] & 0xC0) != 0x80`).
/// Proves every resulting sub-slice `payload[prev..end]` (including the trailing
/// segment) is valid UTF-8.
#[allow(dead_code)]
pub fn validate_utf8_chunk_batched(payload: &[u8], boundaries: &[u32]) -> (result: Result<()>)
    ensures
        result.is_ok() == chunk_boundaries_valid(payload@, boundaries@),
        result.is_ok() ==> forall|seg: int| 0 <= seg <= boundaries@.len() ==> {
            let start = #[trigger] chunk_segment_start(boundaries@, seg);
            let end = chunk_segment_end(payload@.len() as int, boundaries@, seg);
            0 <= start <= end <= payload@.len()
                && utf8_valid(payload@.subrange(start, end), 0)
        },
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), payload@.len()),
    no_unwind
{
    match validate_utf8(payload) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    let mut prev: u32 = 0;
    let mut i: usize = 0;
    while i < boundaries.len()
        invariant
            0 <= i <= boundaries.len(),
            payload.len() <= u32::MAX,
            utf8_valid(payload@, 0),
            prev as int == if i == 0 { 0int } else { boundaries@[i - 1] as int },
            0 <= prev as int <= payload.len(),
            utf8_valid(payload@, prev as int),
            forall|k: int| 0 <= k < i ==> {
                let end = #[trigger] boundaries@[k] as int;
                let p = if k == 0 { 0int } else { boundaries@[k - 1] as int };
                p <= end && boundary_in_payload(payload@, end)
            },
            forall|seg: int| 0 <= seg < i ==> {
                let start = #[trigger] chunk_segment_start(boundaries@, seg);
                let end = chunk_segment_end(payload@.len() as int, boundaries@, seg);
                0 <= start <= end <= payload@.len()
                    && utf8_valid(payload@.subrange(start, end), 0)
            },
        decreases boundaries.len() - i,
    {
        let end = boundaries[i];
        if end < prev || (end as usize) > payload.len() {
            let off = if (end as usize) <= payload.len() { end } else { Error::NO_OFFSET };
            proof {
                assert(!chunk_boundaries_valid(payload@, boundaries@)) by {
                    if chunk_boundaries_valid(payload@, boundaries@) {
                        let b = boundaries@[i as int] as int;
                        assert(prev as int <= b && boundary_in_payload(payload@, b));
                    }
                }
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, off));
        }
        let end_idx = end as usize;
        if end_idx < payload.len() && (payload[end_idx] & 0xC0) == 0x80 {
            proof {
                assert(!boundary_in_payload(payload@, end as int));
                assert(!chunk_boundaries_valid(payload@, boundaries@)) by {
                    if chunk_boundaries_valid(payload@, boundaries@) {
                        let b = boundaries@[i as int] as int;
                        assert(boundary_in_payload(payload@, b));
                    }
                }
            }
            return Err(Error::new(ErrorKind::InvalidUtf8, end));
        }
        proof {
            utf8_boundary_split(payload@, prev as int, end as int);
            let seg = i as int;
            assert(chunk_segment_start(boundaries@, seg) == prev as int);
            assert(chunk_segment_end(payload@.len() as int, boundaries@, seg) == end as int);
        }
        prev = end;
        i += 1;
    }
    proof {
        utf8_boundary_split(payload@, prev as int, payload@.len() as int);
        let last_seg = boundaries@.len() as int;
        assert(chunk_segment_start(boundaries@, last_seg) == prev as int);
        assert(chunk_segment_end(payload@.len() as int, boundaries@, last_seg) == payload@.len() as int);
    }
    Ok(())
}

/// Decoded little-endian boundary word `i` from a packed `u16` or `u32` directory slice.
pub open spec fn encoded_boundary_at(end_words_le: Seq<u8>, i: int, wide_u32: bool) -> int
    recommends
        0 <= i,
        if wide_u32 { i * 4 + 4 <= end_words_le.len() } else { i * 2 + 2 <= end_words_le.len() },
{
    if wide_u32 {
        crate::words::le_word(end_words_le, i * 4)
    } else {
        crate::words::le_u16(end_words_le, i * 2)
    }
}

/// Start offset of segment `seg` (`0 <= seg <= count`) using packed LE directory words.
pub open spec fn encoded_segment_start(end_words_le: Seq<u8>, wide_u32: bool, seg: int) -> int {
    if seg == 0 { 0 } else { encoded_boundary_at(end_words_le, seg - 1, wide_u32) }
}

/// Exclusive end offset of segment `seg` (`0 <= seg <= count`) using packed LE directory words.
pub open spec fn encoded_segment_end(
    payload_len: int,
    end_words_le: Seq<u8>,
    count: u32,
    wide_u32: bool,
    seg: int,
) -> int {
    if seg == count as int {
        payload_len
    } else {
        encoded_boundary_at(end_words_le, seg, wide_u32)
    }
}

/// Exact acceptance predicate for [`validate_utf8_u16_boundaries`].
pub open spec fn encoded_boundaries_valid(
    payload: Seq<u8>,
    end_words_le: Seq<u8>,
    count: u32,
    wide_u32: bool,
) -> bool {
    let stride: int = if wide_u32 { 4 } else { 2 };
    &&& count as int * stride <= u32::MAX
    &&& count as int * stride <= end_words_le.len()
    &&& payload.len() <= u32::MAX
    &&& utf8_valid(payload, 0)
    &&& forall|i: int| 0 <= i < count as int ==> {
        let end = #[trigger] encoded_boundary_at(end_words_le, i, wide_u32);
        let prev = if i == 0 { 0int } else { encoded_boundary_at(end_words_le, i - 1, wide_u32) };
        prev <= end && boundary_in_payload(payload, end)
    }
}

/// Validates a contiguous UTF-8 chunk payload once against packed `u16` or `u32` LE inner ends.
///
/// Designed for `ChunkedList<Str, B>` chunks: reads `count` inner boundary words
/// from `end_words_le` (`u16` LE when `wide_u32 == false`, `u32` LE when `wide_u32 == true`),
/// runs [`validate_utf8`] once on `payload`, and verifies monotonicity and UTF-8
/// character boundaries for every sub-slice.
#[verifier::rlimit(120)]
pub fn validate_utf8_u16_boundaries(
    payload: &[u8],
    end_words_le: &[u8],
    count: u32,
    wide_u32: bool,
) -> (result: Result<()>)
    ensures
        result.is_ok() == encoded_boundaries_valid(payload@, end_words_le@, count, wide_u32),
        result.is_ok() ==> forall|seg: int| 0 <= seg <= count as int ==> {
            let start = #[trigger] encoded_segment_start(end_words_le@, wide_u32, seg);
            let end = encoded_segment_end(payload@.len() as int, end_words_le@, count, wide_u32, seg);
            0 <= start <= end <= payload@.len()
                && utf8_valid(payload@.subrange(start, end), 0)
        },
        result.is_err() ==> crate::error::fault_within(result.unwrap_err(), payload@.len()),
    no_unwind
{
    let stride: u32 = if wide_u32 { 4 } else { 2 };
    let needed = match count.checked_mul(stride) {
        Some(n) => n,
        None => return Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET)),
    };
    if (needed as usize) > end_words_le.len() {
        return Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET));
    }
    match validate_utf8(payload) {
        Ok(()) => {},
        Err(error) => return Err(error),
    }
    let mut prev: u32 = 0;
    let mut i: u32 = 0;
    while i < count
        invariant
            0 <= i <= count,
            stride == if wide_u32 { 4u32 } else { 2u32 },
            needed as int == count as int * stride as int,
            needed as int <= u32::MAX,
            needed as int <= end_words_le.len(),
            payload.len() <= u32::MAX,
            utf8_valid(payload@, 0),
            prev as int == if i == 0 {
                0int
            } else {
                encoded_boundary_at(end_words_le@, i as int - 1, wide_u32)
            },
            0 <= prev as int <= payload.len(),
            utf8_valid(payload@, prev as int),
            forall|k: int| 0 <= k < i as int ==> {
                let end = #[trigger] encoded_boundary_at(end_words_le@, k, wide_u32);
                let p = if k == 0 {
                    0int
                } else {
                    encoded_boundary_at(end_words_le@, k - 1, wide_u32)
                };
                p <= end && boundary_in_payload(payload@, end)
            },
            forall|seg: int| 0 <= seg < i as int ==> {
                let start = #[trigger] encoded_segment_start(end_words_le@, wide_u32, seg);
                let end = encoded_segment_end(
                    payload@.len() as int, end_words_le@, count, wide_u32, seg,
                );
                0 <= start <= end <= payload@.len()
                    && utf8_valid(payload@.subrange(start, end), 0)
            },
        decreases count - i,
    {
        proof {
            assert(i as int * stride as int + stride as int <= needed as int) by(nonlinear_arith)
                requires 0 <= i < count, stride > 0, needed as int == count as int * stride as int;
        }
        let word_off = (i as usize) * (stride as usize);
        let end: u32 = if wide_u32 {
            crate::words::read_contained_word(end_words_le, word_off)
        } else {
            crate::words::read_contained_u16(end_words_le, word_off) as u32
        };
        proof {
            assert(end as int == encoded_boundary_at(end_words_le@, i as int, wide_u32));
        }
        if end < prev || (end as usize) > payload.len() {
            let off = if (end as usize) <= payload.len() { end } else { Error::NO_OFFSET };
            proof {
                assert(!encoded_boundaries_valid(payload@, end_words_le@, count, wide_u32)) by {
                    if encoded_boundaries_valid(payload@, end_words_le@, count, wide_u32) {
                        let b = encoded_boundary_at(end_words_le@, i as int, wide_u32);
                        assert(prev as int <= b && boundary_in_payload(payload@, b));
                    }
                }
            }
            return Err(Error::new(ErrorKind::InvalidBoundary, off));
        }
        let end_idx = end as usize;
        if end_idx < payload.len() && (payload[end_idx] & 0xC0) == 0x80 {
            proof {
                assert(!boundary_in_payload(payload@, end as int));
                assert(!encoded_boundaries_valid(payload@, end_words_le@, count, wide_u32)) by {
                    if encoded_boundaries_valid(payload@, end_words_le@, count, wide_u32) {
                        let b = encoded_boundary_at(end_words_le@, i as int, wide_u32);
                        assert(boundary_in_payload(payload@, b));
                    }
                }
            }
            return Err(Error::new(ErrorKind::InvalidUtf8, end));
        }
        proof {
            utf8_boundary_split(payload@, prev as int, end as int);
            let seg = i as int;
            assert(encoded_segment_start(end_words_le@, wide_u32, seg) == prev as int);
            assert(
                encoded_segment_end(payload@.len() as int, end_words_le@, count, wide_u32, seg)
                    == end as int
            );
        }
        prev = end;
        i += 1;
    }
    proof {
        utf8_boundary_split(payload@, prev as int, payload@.len() as int);
        let last_seg = count as int;
        assert(encoded_segment_start(end_words_le@, wide_u32, last_seg) == prev as int);
        assert(
            encoded_segment_end(payload@.len() as int, end_words_le@, count, wide_u32, last_seg)
                == payload@.len() as int
        );
    }
    Ok(())
}

}

#[cfg(all(test, not(verus_only)))]
mod utf8_tests {
    use super::{is_char_boundary, validate_utf8_chunk_batched, validate_utf8_u16_boundaries};
    use crate::{Error, ErrorKind};

    #[test]
    fn chunk_batched_accepts_valid_multibyte_boundaries_and_empty_segments() {
        // "a" (1) + "¢" (2) + "€" (3) + "🦀" (4) = 10 bytes
        let payload = "a¢€🦀".as_bytes();
        assert_eq!(payload.len(), 10);
        assert!(is_char_boundary(payload, 0));
        assert!(is_char_boundary(payload, 1));
        assert!(!is_char_boundary(payload, 2));
        assert!(is_char_boundary(payload, 3));
        assert!(!is_char_boundary(payload, 4));
        assert!(!is_char_boundary(payload, 5));
        assert!(is_char_boundary(payload, 6));
        assert!(!is_char_boundary(payload, 7));
        assert!(!is_char_boundary(payload, 8));
        assert!(!is_char_boundary(payload, 9));
        assert!(is_char_boundary(payload, 10));
        assert!(!is_char_boundary(payload, 11));

        assert_eq!(validate_utf8_chunk_batched(payload, &[]), Ok(()));
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[0, 1, 1, 3, 6, 10, 10]),
            Ok(())
        );
        assert_eq!(validate_utf8_chunk_batched(b"", &[0, 0]), Ok(()));
    }

    #[test]
    fn chunk_batched_rejects_mid_scalar_and_out_of_order_and_invalid_payload() {
        let payload = "a¢€🦀".as_bytes();
        // Splits "¢" at offset 2
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[1, 2, 6]),
            Err(Error::new(ErrorKind::InvalidUtf8, 2))
        );
        // Splits "€" at offset 4
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[3, 4]),
            Err(Error::new(ErrorKind::InvalidUtf8, 4))
        );
        // Splits "🦀" at offset 9
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[6, 9]),
            Err(Error::new(ErrorKind::InvalidUtf8, 9))
        );
        // Out of order boundaries
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[6, 3]),
            Err(Error::new(ErrorKind::InvalidBoundary, 3))
        );
        // Out of range boundary
        assert_eq!(
            validate_utf8_chunk_batched(payload, &[1, 11]),
            Err(Error::new(ErrorKind::InvalidBoundary, Error::NO_OFFSET))
        );
        // Invalid payload itself fails before boundary check
        let bad = [b'a', 0xff, b'b'];
        assert_eq!(
            validate_utf8_chunk_batched(&bad, &[1, 2]),
            Err(Error::new(ErrorKind::InvalidUtf8, 1))
        );
    }

    #[test]
    fn u16_and_u32_packed_boundaries_validate_and_reject_identically() {
        let payload = "helloλ€🦀world".as_bytes(); // 5 + 2 + 3 + 4 + 5 = 19 bytes
                                                   // Valid boundaries: 0, 5, 7, 10, 14, 19
        let ends_u16: [u8; 10] = [0, 0, 5, 0, 7, 0, 10, 0, 14, 0];
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &ends_u16, 5, false),
            Ok(())
        );
        assert_eq!(validate_utf8_u16_boundaries(payload, &[], 0, false), Ok(()));

        // Truncated directory
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &ends_u16[..9], 5, false),
            Err(Error::new(ErrorKind::Truncated, Error::NO_OFFSET))
        );
        // Overflow count * stride
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &ends_u16, u32::MAX, true),
            Err(Error::new(ErrorKind::ArithmeticOverflow, Error::NO_OFFSET))
        );

        // Wide u32 mode valid
        let mut ends_u32 = [0u8; 16];
        for (idx, val) in [5u32, 7, 10, 14].iter().enumerate() {
            ends_u32[idx * 4..idx * 4 + 4].copy_from_slice(&val.to_le_bytes());
        }
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &ends_u32, 4, true),
            Ok(())
        );

        // Mid-scalar split in u16 mode (offset 8 splits "€" at 7..10)
        let bad_u16: [u8; 4] = [5, 0, 8, 0];
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &bad_u16, 2, false),
            Err(Error::new(ErrorKind::InvalidUtf8, 8))
        );

        // Mid-scalar split in wide u32 mode (offset 12 splits "🦀" at 10..14)
        let mut bad_u32 = [0u8; 8];
        bad_u32[0..4].copy_from_slice(&10u32.to_le_bytes());
        bad_u32[4..8].copy_from_slice(&12u32.to_le_bytes());
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &bad_u32, 2, true),
            Err(Error::new(ErrorKind::InvalidUtf8, 12))
        );

        // Non-monotone boundary in u16 mode
        let unsorted_u16: [u8; 4] = [10, 0, 7, 0];
        assert_eq!(
            validate_utf8_u16_boundaries(payload, &unsorted_u16, 2, false),
            Err(Error::new(ErrorKind::InvalidBoundary, 7))
        );
    }
}
